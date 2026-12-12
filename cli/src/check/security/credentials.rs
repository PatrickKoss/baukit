//! How a deployment hands credentials to its processes: secrets reach them as files that reload,
//! ServiceAccount tokens are narrow and short-lived, and PostgreSQL proves its identity.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use super::{
    LOCAL_MARKER, NAME, line_of, resolve_defaults, runs_on_own_host,
    yaml_tree::{Node, documents},
};
use crate::check::{CONFIG_FILE, Finding, config::SecurityConfig};

const TEST_DIRECTORIES: [&str; 8] = [
    "tests", "test", "testdata", "fixtures", "e2e", "smoke", "benches", "examples",
];
const CHART_SECRET_VOLUME: &str = "baukit-secrets";
const API_SERVER_CA: &str = "kube-root-ca.crt";
const MAX_TOKEN_SECONDS: u64 = 3600;
const DATABASE_SCHEMES: [&str; 2] = ["postgres://", "postgresql://"];
const TLS_PARAMETERS: [&str; 2] = ["sslmode", "ssl-mode"];
const VERIFIED_TLS: &str = "verify-full";
const LOOPBACK_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];
const ENVIRONMENT_SUFFIX: &str = "_ENVIRONMENT";
const CHART_ENVIRONMENT: &str = "deploymentEnvironment";

/// Findings of a product's manifests. `[security.env-secrets]` accepts secrets in the environment
/// per file, so those findings stay apart until every file was read.
#[derive(Debug, Default)]
pub(super) struct Credentials {
    findings: Vec<Finding>,
    env_secrets: BTreeMap<String, Vec<Finding>>,
}

impl Credentials {
    pub(super) fn read(&mut self, path: &Path, shown: &str, text: &str) {
        match path.extension().and_then(|extension| extension.to_str()) {
            Some("yaml" | "yml") => self.read_yaml(shown, text),
            Some("toml") => self.read_toml(shown, text),
            _ => {}
        }
    }

    fn read_yaml(&mut self, shown: &str, text: &str) {
        if is_test_manifest(shown) {
            return;
        }
        let file = File { shown, text };
        for document in documents(text).unwrap_or_default() {
            let env_secrets = env_secret_findings(&file, &document);
            if !env_secrets.is_empty() {
                self.env_secrets
                    .entry(shown.to_owned())
                    .or_default()
                    .extend(env_secrets);
            }
            self.findings.extend(sub_path_findings(&file, &document));
            self.findings.extend(token_findings(&file, &document));
            if !declares_local(&document) {
                let mut values = Vec::new();
                document.walk("", &mut |_, node| {
                    if let Node::Scalar(value) = node {
                        values.push(value.as_str());
                    }
                });
                self.findings.extend(database_findings(&file, &values));
            }
        }
    }

    fn read_toml(&mut self, shown: &str, text: &str) {
        let Ok(document) = text.parse::<toml::Table>() else {
            return;
        };
        if is_test_manifest(shown) {
            return;
        }
        let document = toml::Value::Table(document);
        let mut values = Vec::new();
        toml_strings(&document, &mut values);
        self.findings
            .extend(database_findings(&File { shown, text }, &values));
    }

    pub(super) fn into_findings(self, config: &SecurityConfig) -> Vec<Finding> {
        let Self {
            mut findings,
            mut env_secrets,
        } = self;
        for (path, reason) in &config.env_secrets {
            let problem = if reason.trim().is_empty() {
                "has no reason; say which program reads the secret and why it cannot read a file"
            } else if env_secrets.remove(path).is_none() {
                "passes no secret through the environment; remove the entry"
            } else {
                continue;
            };
            findings.push(Finding::error(
                NAME,
                CONFIG_FILE,
                format!("[security.env-secrets] `{path}` {problem}"),
            ));
        }
        findings.extend(env_secrets.into_values().flatten());
        findings
    }
}

struct File<'a> {
    shown: &'a str,
    text: &'a str,
}

impl File<'_> {
    /// A finding at the first line that holds `needle`.
    fn error(&self, needle: &str, message: String) -> Finding {
        let finding = Finding::error(NAME, self.shown, message);
        match self.text.find(needle) {
            Some(offset) => finding.at_line(line_of(self.text, offset)),
            None => finding,
        }
    }
}

fn is_test_manifest(shown: &str) -> bool {
    Path::new(shown).components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| TEST_DIRECTORIES.contains(&name))
    })
}

fn env_secret_findings(file: &File<'_>, document: &Node) -> Vec<Finding> {
    let mut findings = Vec::new();
    document.walk("", &mut |key, node| {
        if let Some(variable) = node.text("name")
            && node
                .map("valueFrom")
                .is_some_and(|source| source.map("secretKeyRef").is_some())
        {
            findings.push(file.error(
                variable,
                format!("`{variable}` takes a secret from `secretKeyRef`, so every child process sees it and a rotation needs a restart; mount it as a file or state a reason in `[security.env-secrets]` of {CONFIG_FILE}"),
            ));
        }
        if key == "envFrom" && node.map("secretRef").is_some() {
            findings.push(file.error(
                "envFrom",
                format!("`envFrom` passes a whole Secret through the environment, so every child process sees it and a rotation needs a restart; mount it as files or state a reason in `[security.env-secrets]` of {CONFIG_FILE}"),
            ));
        }
        if node.text("secretDelivery") == Some("env") {
            findings.push(file.error(
                "secretDelivery",
                format!("`secretDelivery: env` passes every secret through the environment, so every child process sees them and a rotation needs a restart; use `files` or state a reason in `[security.env-secrets]` of {CONFIG_FILE}"),
            ));
        }
    });
    findings
}

fn sub_path_findings(file: &File<'_>, document: &Node) -> Vec<Finding> {
    let mut secret_volumes = BTreeSet::from([CHART_SECRET_VOLUME]);
    let mut mounts = Vec::new();
    document.walk("", &mut |_, node| {
        let Some(name) = node.text("name") else {
            return;
        };
        if holds_secret(node) {
            secret_volumes.insert(name);
        }
        if let Some(path) = node.text("mountPath")
            && (node.text("subPath").is_some() || node.text("subPathExpr").is_some())
        {
            mounts.push((name, path));
        }
    });
    mounts
        .into_iter()
        .filter(|(volume, _)| secret_volumes.contains(volume))
        .map(|(volume, path)| {
            file.error(
                path,
                format!("`{path}` mounts the secret volume `{volume}` with `subPath`, and the kubelet never updates such a mount; mount the directory"),
            )
        })
        .collect()
}

fn holds_secret(volume: &Node) -> bool {
    let projected = volume
        .map("projected")
        .and_then(|projected| projected.get("sources"))
        .map_or(&[][..], Node::items);
    volume.map("secret").is_some()
        || projected
            .iter()
            .any(|source| source.map("secret").is_some())
}

fn token_findings(file: &File<'_>, document: &Node) -> Vec<Finding> {
    let mut findings = Vec::new();
    document.walk("", &mut |_, node| {
        let sources = node.get("sources").map_or(&[][..], Node::items);
        // A token next to the cluster CA is for the API server, whose audience is the default.
        let for_api_server = sources.iter().any(|source| {
            source
                .map("configMap")
                .and_then(|config| config.text("name"))
                == Some(API_SERVER_CA)
        });
        for token in sources
            .iter()
            .filter_map(|source| source.map("serviceAccountToken"))
        {
            if token.text("audience").is_none() && !for_api_server {
                findings.push(file.error(
                    "serviceAccountToken",
                    "a projected ServiceAccount token without `audience` also opens the API server; name the service that checks it".to_owned(),
                ));
            }
            let lifetime = token
                .text("expirationSeconds")
                .and_then(|seconds| seconds.parse::<u64>().ok());
            if let Some(seconds) = lifetime.filter(|seconds| *seconds > MAX_TOKEN_SECONDS) {
                findings.push(file.error(
                    "expirationSeconds",
                    format!("a projected ServiceAccount token lives {seconds} s; set `expirationSeconds` to {MAX_TOKEN_SECONDS} or less"),
                ));
            }
        }
    });
    findings
}

/// Whether the manifest sets its own deployment environment to `local`.
fn declares_local(document: &Node) -> bool {
    let is_environment = |name: &str| name.ends_with(ENVIRONMENT_SUFFIX);
    let mut local = false;
    document.walk("", &mut |key, node| {
        local |= match node {
            Node::Scalar(value) => {
                let named = is_environment(key) || key == CHART_ENVIRONMENT;
                let literal = value.split_once('=');
                (named && value == LOCAL_MARKER)
                    || literal
                        .is_some_and(|(name, value)| is_environment(name) && value == LOCAL_MARKER)
            }
            Node::Map(_) => {
                node.text("name").is_some_and(is_environment)
                    && node.text("value") == Some(LOCAL_MARKER)
            }
            Node::List(_) => false,
        };
    });
    local
}

fn toml_strings<'a>(value: &'a toml::Value, strings: &mut Vec<&'a str>) {
    match value {
        toml::Value::String(text) => strings.push(text),
        toml::Value::Array(items) => items.iter().for_each(|item| toml_strings(item, strings)),
        toml::Value::Table(entries) => entries
            .iter()
            .for_each(|(_, entry)| toml_strings(entry, strings)),
        _ => {}
    }
}

fn database_findings(file: &File<'_>, values: &[&str]) -> Vec<Finding> {
    if file.shown.to_ascii_lowercase().contains(LOCAL_MARKER) || runs_on_own_host(file.shown) {
        return Vec::new();
    }
    values
        .iter()
        .filter_map(|value| resolve_defaults(value))
        .filter_map(|value| unverified_host(&value))
        .map(|(host, mode)| {
            file.error(
                &host,
                format!("the database URL for `{host}` has {mode}, so the client accepts any server; set `sslmode={VERIFIED_TLS}` and `sslrootcert`"),
            )
        })
        .collect()
}

/// The host of a PostgreSQL URL that does not verify the server, and what the URL says instead.
fn unverified_host(value: &str) -> Option<(String, String)> {
    let (_, rest) = DATABASE_SCHEMES
        .iter()
        .find_map(|scheme| value.split_once(scheme))?;
    let url = rest
        .split(|character: char| character.is_whitespace() || matches!(character, '"' | '\'' | '`'))
        .next()?;
    let (location, query) = url.split_once('?').unwrap_or((url, ""));
    let authority = location.split('/').next()?;
    let address = authority
        .rsplit_once('@')
        .map_or(authority, |(_, address)| address);
    let host = match address.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        _ => address,
    };
    if host.is_empty() || LOOPBACK_HOSTS.contains(&host) {
        return None;
    }
    let mode = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(name, _)| TLS_PARAMETERS.contains(name))
        .map(|(_, mode)| mode)
        .next_back();
    match mode {
        Some(VERIFIED_TLS) => None,
        Some(mode) => Some((host.to_owned(), format!("`sslmode={mode}`"))),
        None => Some((host.to_owned(), "no `sslmode`".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(path: &str, text: &str, config: &SecurityConfig) -> Vec<String> {
        let mut credentials = Credentials::default();
        credentials.read(Path::new(path), path, text);
        credentials
            .into_findings(config)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn check(path: &str, text: &str) -> Vec<String> {
        findings(path, text, &SecurityConfig::default())
    }

    fn assert_one(path: &str, text: &str, expected: &str) {
        let found = check(path, text);
        assert!(
            matches!(found.as_slice(), [only] if only.contains(expected)),
            "{text}\n{found:?}"
        );
    }

    fn accepted(path: &str, reason: &str) -> SecurityConfig {
        SecurityConfig {
            env_secrets: BTreeMap::from([(path.to_owned(), reason.to_owned())]),
        }
    }

    const ENV: &str = "spec:\n  containers:\n    - name: media\n      env:\n        - name: SIGNING_KEY\n          valueFrom:\n            secretKeyRef: {name: media, key: signing}\n";

    #[test]
    fn a_secret_in_the_environment_is_an_error() {
        assert_one(
            "deploy/media.yaml",
            ENV,
            "deploy/media.yaml:5: `SIGNING_KEY` takes a secret from `secretKeyRef`",
        );
        assert_one(
            "deploy/chart/templates/job.yaml",
            "spec:\n  {{- if .Values.on }}\n  envFrom:\n    - secretRef:\n        name: {{ .Values.secret }}\n  {{- end }}\n",
            "job.yaml:3: `envFrom` passes a whole Secret",
        );
        assert_one(
            "deploy/values.yaml",
            "config:\n  secretDelivery: env\n",
            "deploy/values.yaml:2: `secretDelivery: env`",
        );
    }

    #[test]
    fn mounted_secrets_config_maps_and_crd_schemas_pass() {
        for text in [
            "config:\n  secretDelivery: files\n",
            "env:\n  - name: RELEASE\n    valueFrom:\n      configMapKeyRef: {name: release, key: id}\n",
            "envFrom:\n  - configMapRef: {name: settings}\n",
            "valueFrom:\n  properties:\n    secretKeyRef:\n      type: object\n",
            "valuesFrom:\n  - kind: Secret\n    name: overrides\n",
        ] {
            assert_eq!(check("deploy/app.yaml", text), [""; 0], "{text}");
        }
        assert_eq!(check("deploy/smoke/templates/pod.yaml", ENV), [""; 0]);
    }

    #[test]
    fn an_environment_secret_passes_with_a_reason_that_is_still_needed() {
        let path = "deploy/media.yaml";
        assert_eq!(
            findings(path, ENV, &accepted(path, "nginx reads only getenv")),
            [""; 0]
        );
        let blank = findings(path, ENV, &accepted(path, " "));
        assert_eq!(blank.len(), 2, "{blank:?}");
        assert!(blank.iter().any(|found| found.contains("has no reason")));
        let stale = findings(path, "kind: Pod\n", &accepted(path, "nginx reads getenv"));
        assert!(
            matches!(stale.as_slice(), [only] if only.contains("remove the entry")),
            "{stale:?}"
        );
    }

    #[test]
    fn a_sub_path_on_a_secret_volume_is_an_error() {
        let pod = |volume: &str| {
            format!(
                "spec:\n  containers:\n    - name: api\n      volumeMounts:\n        - {{name: key, mountPath: /etc/key.pem, subPath: key.pem}}\n  volumes:\n    - name: key\n      {volume}\n"
            )
        };
        for volume in [
            "secret: {secretName: key}",
            "projected: {sources: [{secret: {name: key}}]}",
        ] {
            assert_one(
                "deploy/pod.yaml",
                &pod(volume),
                "deploy/pod.yaml:5: `/etc/key.pem` mounts the secret volume `key` with `subPath`",
            );
        }
        assert_one(
            "deploy/values.yaml",
            "api:\n  volumeMounts:\n    - {name: baukit-secrets, mountPath: /run/token, subPath: TOKEN}\n",
            "secret volume `baukit-secrets`",
        );
        assert_eq!(
            check("deploy/pod.yaml", &pod("configMap: {name: key}")),
            [""; 0]
        );
        let directory = pod("secret: {secretName: key}").replace(", subPath: key.pem", "");
        assert_eq!(check("deploy/pod.yaml", &directory), [""; 0]);
    }

    #[test]
    fn a_projected_token_names_its_audience_and_lives_an_hour_at_most() {
        let volume = |token: &str, other: &str| {
            format!(
                "volumes:\n  - name: token\n    projected:\n      sources:\n        - serviceAccountToken: {{path: token{token}}}\n{other}"
            )
        };
        let path = "deploy/pod.yaml";
        assert_one(path, &volume("", ""), "without `audience`");
        assert_one(
            path,
            &volume(", audience: idp, expirationSeconds: 7200", ""),
            "lives 7200 s",
        );
        assert_eq!(
            check(
                path,
                &volume(", audience: idp, expirationSeconds: 3600", "")
            ),
            [""; 0]
        );
        let cluster_ca = "        - configMap: {name: kube-root-ca.crt}\n";
        assert_eq!(check(path, &volume("", cluster_ca)), [""; 0]);
        assert_one(
            path,
            &volume(", expirationSeconds: 3607", cluster_ca),
            "lives 3607 s",
        );
    }

    #[test]
    fn a_deployed_database_url_verifies_the_server() {
        let values =
            |query: &str| format!("overrides:\n  DATABASE__URL: postgres://db.prod/app{query}\n");
        let path = "deploy/values.yaml";
        assert_one(
            path,
            &values(""),
            "values.yaml:2: the database URL for `db.prod` has no `sslmode`",
        );
        for mode in ["disable", "prefer", "require", "verify-ca"] {
            assert_one(
                path,
                &values(&format!("?sslmode={mode}")),
                &format!("has `sslmode={mode}`"),
            );
        }
        assert_one(
            "config/production.toml",
            "[database]\nurl = \"postgresql://app:pw@db.prod:5432/app\"\n",
            "production.toml:2: the database URL for `db.prod` has no `sslmode`",
        );
        assert_eq!(
            check(path, &values("?sslrootcert=/ca.crt&sslmode=verify-full")),
            [""; 0]
        );
    }

    #[test]
    fn database_urls_of_local_stacks_may_skip_tls() {
        let values = "DATABASE__URL: postgres://app:app@postgres:5432/app\n";
        for path in [
            "compose.yaml",
            "deploy/local/dependencies.yaml",
            "e2e/stack.yaml",
            ".github/workflows/ci.yml",
        ] {
            assert_eq!(check(path, values), [""; 0], "{path}");
        }
        for declaration in [
            "SHOP_ENVIRONMENT: local\n",
            "deploymentEnvironment: local\n",
            "literals: [SHOP_ENVIRONMENT=local]\n",
            "env: [{name: SHOP_ENVIRONMENT, value: local}]\n",
        ] {
            let text = format!("{values}{declaration}");
            assert_eq!(check("deploy/dev/app.yaml", &text), [""; 0], "{text}");
        }
        assert_eq!(check("deploy/dev/app.yaml", values).len(), 1);
        assert_eq!(
            check(
                "config/default.toml",
                "url = \"postgres://app:app@localhost:5432/app\"\n"
            ),
            [""; 0]
        );
    }
}
