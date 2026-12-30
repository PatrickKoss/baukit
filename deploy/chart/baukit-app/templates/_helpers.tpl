{{/* Expand the chart name. */}}
{{- define "baukit-app.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{/* Create a release-scoped name. */}}
{{- define "baukit-app.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := include "baukit-app.name" . -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end }}

{{/* Stable Redis name: products use redis://<release>-redis:6379. */}}
{{- define "baukit-app.redisName" -}}
{{- printf "%s-redis" .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{/* Stable flagd name: the OFREP endpoint is http://<release>-flagd:<flags.ports.ofrep>. */}}
{{- define "baukit-app.flagdName" -}}
{{- printf "%s-flagd" .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{/* Chart label. */}}
{{- define "baukit-app.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{/* Normalize a value for use as a Kubernetes label value. */}}
{{- define "baukit-app.labelValue" -}}
{{- regexReplaceAll "[^a-z0-9_.-]" (. | lower) "-" | trimAll "-." | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{/* Labels common to every chart resource. */}}
{{- define "baukit-app.labels" -}}
helm.sh/chart: {{ include "baukit-app.chart" . }}
{{ include "baukit-app.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/part-of: {{ include "baukit-app.labelValue" .Values.product }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
baukit.dev/product: {{ include "baukit-app.labelValue" .Values.product }}
{{- end }}

{{/* Labels shared by every process in this release. */}}
{{- define "baukit-app.selectorLabels" -}}
app.kubernetes.io/name: {{ include "baukit-app.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/* Add the process identity required by the telemetry identity convention. */}}
{{- define "baukit-app.processLabels" -}}
{{ include "baukit-app.labels" .root }}
app.kubernetes.io/component: {{ .process }}
baukit.dev/process: {{ .process }}
{{- end }}

{{/* Immutable workload selector labels. */}}
{{- define "baukit-app.processSelectorLabels" -}}
{{ include "baukit-app.selectorLabels" .root }}
baukit.dev/process: {{ .process }}
{{- end }}

{{/* Helm creates the egress policies of the migrate Job before the Job and deletes them after it. They allow DNS themselves, because the release-wide rule does not exist at a first install. */}}
{{- define "baukit-app.migrateEgressHook" -}}
helm.sh/hook: pre-install,pre-upgrade
helm.sh/hook-weight: "-10"
helm.sh/hook-delete-policy: before-hook-creation,hook-succeeded
{{- end -}}

{{/* Deployment selector: process labels plus the baukit.dev/workload label Flagger rewrites to <name>-primary. */}}
{{- define "baukit-app.workloadSelectorLabels" -}}
{{ include "baukit-app.processSelectorLabels" . }}
baukit.dev/workload: {{ printf "%s-%s" (include "baukit-app.fullname" .root) .process }}
{{- end }}

{{/* Normalize product/config prefix to ConfigLoader's environment convention. */}}
{{- define "baukit-app.envPrefix" -}}
{{- $prefix := default .Values.product .Values.config.envPrefix -}}
{{- $normalized := regexReplaceAll "[^A-Z0-9_]" ($prefix | upper) "_" | trimAll "_" -}}
{{- required "product or config.envPrefix must produce a non-empty environment prefix" $normalized -}}
{{- end }}

{{/* Render shared environment and process-specific listener/drain overrides. */}}
{{- define "baukit-app.env" -}}
{{- $root := .root -}}
{{- $process := .process -}}
{{- $prefix := include "baukit-app.envPrefix" $root -}}
{{- if not (has $root.Values.deploymentEnvironment (list "local" "testing" "staging" "production")) -}}
{{- fail "deploymentEnvironment must be local, testing, staging, or production" -}}
{{- end -}}
- name: {{ printf "%s_ENVIRONMENT" $prefix }}
  value: {{ $root.Values.deploymentEnvironment | quote }}
{{- include "baukit-app.backingEnv" . }}
{{- with $root.Values.config.otlpEndpoint }}
- name: OTEL_EXPORTER_OTLP_ENDPOINT
  value: {{ . | quote }}
{{- end }}
{{- with $root.Values.config.tracesSampler }}
- name: OTEL_TRACES_SAMPLER
  value: {{ . | quote }}
{{- end }}
{{- with $root.Values.config.tracesSamplerArg }}
- name: OTEL_TRACES_SAMPLER_ARG
  value: {{ . | quote }}
{{- end }}
{{- if not (include "baukit-app.secretFiles" $root) }}
{{- range $entry := include "baukit-app.secretEntries" . | fromYamlArray }}
- name: {{ printf "%s__%s" $prefix $entry.name }}
  valueFrom:
    secretKeyRef:
      name: {{ $entry.secret | quote }}
      key: {{ $entry.key | quote }}
{{- end }}
{{- else if include "baukit-app.secretSources" . }}
- name: {{ printf "%s_SECRETS_DIR" $prefix }}
  value: {{ include "baukit-app.secretsDir" $root }}
{{- end }}
{{- $overrides := deepCopy $root.Values.config.overrides -}}
{{- if and (include "baukit-app.redisClient" .) (include "baukit-app.redisMode" $root) }}
{{- if not (hasKey $overrides "RATE_LIMIT__REDIS_KEY_NAMESPACE") }}
{{- $_ := set $overrides "RATE_LIMIT__REDIS_KEY_NAMESPACE" (include "baukit-app.redisKeyNamespace" $root) -}}
{{- end }}
{{- end }}
{{- if eq $process "api" }}
{{- if $root.Values.mcp.enabled }}
{{- if empty $root.Values.mcp.allowedHosts }}
{{- fail "mcp.allowedHosts must not be empty when MCP is enabled" }}
{{- end }}
{{- $_ := set $overrides "MCP__ENABLED" "true" -}}
{{- $_ := set $overrides "MCP__RESOURCE_URL" (required "mcp.resourceUrl is required" $root.Values.mcp.resourceUrl) -}}
{{- $_ := set $overrides "MCP__ISSUER" (required "mcp.issuer is required" $root.Values.mcp.issuer) -}}
{{- with $root.Values.mcp.jwksUri }}
{{- $_ := set $overrides "MCP__JWKS_URI" . -}}
{{- end }}
{{- $_ := set $overrides "MCP__ALLOWED_HOSTS" (toJson $root.Values.mcp.allowedHosts) -}}
{{- $_ := set $overrides "MCP__ALLOWED_ORIGINS" (toJson $root.Values.mcp.allowedOrigins) -}}
{{- $_ := set $overrides "MCP__MAX_REQUEST_BODY_BYTES" (toString $root.Values.mcp.maxRequestBodyBytes) -}}
{{- $_ := set $overrides "MCP__REQUESTS_PER_MINUTE" (toString $root.Values.mcp.requestsPerMinute) -}}
{{- end }}
{{- if $root.Values.browserSession.enabled }}
{{- $session := $root.Values.browserSession -}}
{{- if empty $session.allowedOrigins }}
{{- fail "browserSession.allowedOrigins must list the web origins when browser sessions are enabled" }}
{{- end }}
{{- if empty $session.redirectUris }}
{{- fail "browserSession.redirectUris must not be empty when browser sessions are enabled" }}
{{- end }}
{{- $_ := set $overrides "AUTH__BROWSER_SESSION__ENABLED" "true" -}}
{{- $_ := set $overrides "HTTP__CORS_ALLOWED_ORIGINS" (toJson $session.allowedOrigins) -}}
{{- $_ := set $overrides "AUTH__BROWSER_SESSION__REDIRECT_URIS" (toJson $session.redirectUris) -}}
{{- $_ := set $overrides "AUTH__BROWSER_SESSION__PUBLIC_API_ORIGIN" (required "browserSession.publicApiOrigin is required" $session.publicApiOrigin) -}}
{{- with $session.postLogoutRedirectUri }}
{{- $_ := set $overrides "AUTH__BROWSER_SESSION__POST_LOGOUT_REDIRECT_URI" . -}}
{{- end }}
{{- end }}
{{- $_ := set $overrides "HTTP__PORT" (toString $root.Values.api.ports.http) -}}
{{- $_ := set $overrides "OPS__PORT" (toString $root.Values.api.ports.ops) -}}
{{- $_ := set $overrides "SHUTDOWN__DRAIN_TIMEOUT" (include "baukit-app.apiDrainSeconds" $root) -}}
{{- else if and (eq $process "worker") $root.Values.worker.ops.enabled }}
{{- $_ := set $overrides "OPS__PORT" (toString $root.Values.worker.ops.port) -}}
{{- $_ := set $overrides "SHUTDOWN__DRAIN_TIMEOUT" (include "baukit-app.workerDrainSeconds" $root) -}}
{{- end }}
{{- if and (eq $process "worker") (include "baukit-app.postgresDirect" .) (not (hasKey $overrides "DATABASE__MAX_CONNECTIONS")) }}
{{- $pool := printf "%s__DATABASE__MAX_CONNECTIONS" $prefix -}}
{{- $own := dict -}}
{{- range $root.Values.worker.env }}{{- $_ := set $own .name true -}}{{- end }}
{{- if not (hasKey $own $pool) }}
{{- $_ := set $overrides "DATABASE__MAX_CONNECTIONS" (include "baukit-app.directWorkerPool" $root) -}}
{{- end }}
{{- end }}
{{- range $key, $value := $overrides }}
- name: {{ printf "%s__%s" $prefix (regexReplaceAll "[^A-Z0-9_]" ($key | upper) "_") }}
  value: {{ $value | toString | quote }}
{{- end }}
{{- end }}

{{/* Render a pinned image reference from (dict "image" <values> "name" <values path>). */}}
{{- define "baukit-app.image" -}}
{{- $image := .image -}}
{{- $repository := required (printf "%s.image.repository is required" .name) $image.repository -}}
{{- $tag := toString (default "" $image.tag) -}}
{{- $digest := toString (default "" $image.digest) -}}
{{- if eq $tag "latest" -}}
{{- fail (printf "%s.image.tag must not be latest; pin a release tag or set %s.image.digest" .name .name) -}}
{{- end -}}
{{- if $digest -}}
{{- if not (regexMatch "^sha256:[a-f0-9]{64}$" $digest) -}}
{{- fail (printf "%s.image.digest must look like sha256:<64 hex characters>" .name) -}}
{{- end -}}
{{- if $tag -}}
{{- printf "%s:%s@%s" $repository $tag $digest -}}
{{- else -}}
{{- printf "%s@%s" $repository $digest -}}
{{- end -}}
{{- else if $tag -}}
{{- printf "%s:%s" $repository $tag -}}
{{- else -}}
{{- fail (printf "%s.image.tag or %s.image.digest is required" .name .name) -}}
{{- end -}}
{{- end }}

{{/* ServiceAccount used by every pod in the release. */}}
{{- define "baukit-app.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "baukit-app.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- required "serviceAccount.name is required when serviceAccount.create is false" .Values.serviceAccount.name -}}
{{- end -}}
{{- end }}

{{/* Pod spec fields shared by every process: (dict "root" $ "process" <name>). */}}
{{- define "baukit-app.podIdentity" -}}
serviceAccountName: {{ include "baukit-app.serviceAccountName" .root }}
automountServiceAccountToken: {{ .root.Values.serviceAccount.automountToken }}
{{- with include "baukit-app.priorityClass" .root }}
{{ . }}
{{- end }}
{{- end }}

{{/* Priority class line of a pod spec; empty without priorityClassName. */}}
{{- define "baukit-app.priorityClass" -}}
{{- with .Values.priorityClassName }}
{{- if not (has . $.Values.allowedPriorityClasses) }}
{{- fail (printf "priorityClassName %s is not in allowedPriorityClasses" .) }}
{{- end }}
{{- printf "priorityClassName: %s" . }}
{{- end }}
{{- end }}

{{/* NetworkPolicy egress rules to the cluster DNS. */}}
{{- define "baukit-app.dnsEgress" -}}
- to:
    - namespaceSelector:
        {{- toYaml .Values.networkPolicy.dns.namespaceSelector | nindent 8 }}
      podSelector:
        {{- toYaml .Values.networkPolicy.dns.podSelector | nindent 8 }}
  ports:
    - port: 53
      protocol: UDP
    - port: 53
      protocol: TCP
{{- if .Values.networkPolicy.dns.k3sCompatible }}
# k3s commonly evaluates the CoreDNS Service IP before DNAT, where the
# pod-selected rule above cannot match. Restrict this compatibility rule
# to DNS ports while leaving it destination-independent.
- ports:
    - port: 53
      protocol: UDP
    - port: 53
      protocol: TCP
{{- end }}
{{- end }}

{{/* Pods the process runs at the low end: the HPA minimum for an autoscaled API. */}}
{{- define "baukit-app.podCount" -}}
{{- if eq .process "redis" -}}
{{- int .root.Values.redis.replicas -}}
{{- else if eq .process "flagd" -}}
{{- int .root.Values.flags.replicas -}}
{{- else if and (eq .process "api") .root.Values.autoscaling.enabled -}}
{{- int .root.Values.autoscaling.minReplicas -}}
{{- else -}}
{{- int (index .root.Values .process).replicas -}}
{{- end -}}
{{- end }}

{{/* "true" when a process can run more than one pod: (dict "root" $ "process" <name>). */}}
{{- define "baukit-app.replicated" -}}
{{- $autoscaled := and (eq .process "api") .root.Values.autoscaling.enabled (gt (int .root.Values.autoscaling.maxReplicas) 1) -}}
{{- if or $autoscaled (gt (int (include "baukit-app.podCount" .)) 1) -}}
true
{{- end -}}
{{- end }}

{{/* Integer part of an IntOrString and whether it is a percentage. */}}
{{- define "baukit-app.percentOf" -}}
{{- $text := toString . -}}
{{- if hasSuffix "%" $text -}}
{{- int (trimSuffix "%" $text) -}}
{{- end -}}
{{- end }}

{{/* RollingUpdate strategy that never takes every pod down of a process with pods: (dict "root" $ "process" <name> "strategy" <values>). */}}
{{- define "baukit-app.rollingUpdate" -}}
{{- $unavailable := toString .strategy.maxUnavailable -}}
{{- $percent := include "baukit-app.percentOf" $unavailable -}}
{{- $pods := int (include "baukit-app.podCount" .) -}}
{{- if and (gt $pods 0) (or (and $percent (ge (int $percent) 100)) (and (not $percent) (ge (int $unavailable) $pods))) -}}
{{- fail (printf "%s.strategy.maxUnavailable (%s) would take every pod down; keep it below the replica count" .process $unavailable) -}}
{{- end -}}
type: RollingUpdate
rollingUpdate:
  maxUnavailable: {{ include "baukit-app.intOrPercent" .strategy.maxUnavailable }}
  maxSurge: {{ include "baukit-app.intOrPercent" .strategy.maxSurge }}
{{- end }}

{{/* Recreate for a single-instance worker, else its RollingUpdate. */}}
{{- define "baukit-app.workerStrategy" -}}
{{- if not .Values.worker.singleInstance -}}
{{- include "baukit-app.rollingUpdate" (dict "root" . "process" "worker" "strategy" .Values.worker.strategy) -}}
{{- else if gt (int .Values.worker.replicas) 1 -}}
{{- fail (printf "worker.singleInstance allows at most one replica, but worker.replicas is %d" (int .Values.worker.replicas)) -}}
{{- else -}}
type: Recreate
{{- end -}}
{{- end }}

{{/* Container resources with memory limit equal to the request; the schema requires ephemeral-storage and forbids a CPU limit. */}}
{{- define "baukit-app.resources" -}}
{{- $requests := default dict .resources.requests -}}
{{- $limits := default dict .resources.limits -}}
{{- if or (not (hasKey $requests "memory")) (ne (toString $requests.memory) (toString (get $limits "memory"))) -}}
{{- fail (printf "%s.resources.limits.memory must equal %s.resources.requests.memory" .name .name) -}}
{{- end -}}
{{- toYaml .resources -}}
{{- end }}

{{/* Node spread for a replicated process; one pod gets none: (dict "root" $ "process" <name>). */}}
{{- define "baukit-app.topologySpread" -}}
{{- if include "baukit-app.replicated" . -}}
{{- $spread := .root.Values.topologySpread -}}
topologySpreadConstraints:
  - maxSkew: {{ $spread.maxSkew }}
    topologyKey: kubernetes.io/hostname
    whenUnsatisfiable: {{ $spread.whenUnsatisfiable }}
    labelSelector:
      matchLabels:
        {{- include "baukit-app.processSelectorLabels" . | nindent 8 }}
{{- end -}}
{{- end }}

{{/* Writable /tmp for read-only root filesystems. */}}
{{- define "baukit-app.tmpVolumeMount" -}}
- name: tmp
  mountPath: /tmp
{{- end }}

{{- define "baukit-app.tmpVolume" -}}
- name: tmp
  emptyDir:
    sizeLimit: {{ .Values.tmpVolume.sizeLimit }}
{{- end }}

{{/* The chart owns the tmp volume and the /tmp mount; values that add either would collide. Every emptyDir needs a sizeLimit. */}}
{{- define "baukit-app.assertNoTmpOverride" -}}
{{- range .volumes }}
{{- if eq (toString .name) "tmp" }}
{{- fail (printf "%s.volumes must not define a volume named tmp; the chart already mounts one at /tmp" $.process) }}
{{- end }}
{{- end }}
{{- range .volumeMounts }}
{{- if or (eq (toString .name) "tmp") (eq (trimSuffix "/" (toString .mountPath)) "/tmp") }}
{{- fail (printf "%s.volumeMounts must not mount tmp or /tmp; the chart already mounts an emptyDir at /tmp" $.process) }}
{{- end }}
{{- end }}
{{- range .volumes }}
{{- if and (hasKey . "emptyDir") (not (get (default dict .emptyDir) "sizeLimit")) }}
{{- fail (printf "%s.volumes[%s].emptyDir needs a sizeLimit" $.process (toString .name)) }}
{{- end }}
{{- end }}
{{- end }}

{{/* API drain timeout: grace minus the preStop sleep minus the flush and exit slack. */}}
{{- define "baukit-app.apiDrainSeconds" -}}
{{- $grace := int .Values.api.terminationGracePeriodSeconds -}}
{{- $sleep := int .Values.api.preStopSleepSeconds -}}
{{- $slack := 5 -}}
{{- $drain := sub (sub $grace $sleep) $slack -}}
{{- if le $drain 0 -}}
{{- fail (printf "api.terminationGracePeriodSeconds (%d) must exceed api.preStopSleepSeconds (%d) plus %d s of shutdown slack" $grace $sleep $slack) -}}
{{- end -}}
{{- $drain -}}
{{- end }}

{{/* Worker drain timeout: grace minus the preStop sleep (with the ops Service) minus the time to release leases and flush telemetry. */}}
{{- define "baukit-app.workerDrainSeconds" -}}
{{- $grace := int .Values.worker.terminationGracePeriodSeconds -}}
{{- $sleep := 0 -}}
{{- if .Values.worker.ops.enabled -}}
{{- $sleep = int .Values.worker.preStopSleepSeconds -}}
{{- end -}}
{{- $reserve := 15 -}}
{{- $drain := sub (sub $grace $sleep) $reserve -}}
{{- if le $drain 0 -}}
{{- fail (printf "worker.terminationGracePeriodSeconds (%d) must exceed worker.preStopSleepSeconds (%d) plus the %d s shutdown reserve" $grace $sleep $reserve) -}}
{{- end -}}
{{- $drain -}}
{{- end }}

{{/* preStop sleep below the grace period: (dict "name" <values path> "values" <values>). */}}
{{- define "baukit-app.preStopSeconds" -}}
{{- $grace := int .values.terminationGracePeriodSeconds -}}
{{- $sleep := int .values.preStopSleepSeconds -}}
{{- if ge $sleep $grace -}}
{{- fail (printf "%s.preStopSleepSeconds (%d) must be lower than %s.terminationGracePeriodSeconds (%d)" .name $sleep .name $grace) -}}
{{- end -}}
{{- $sleep -}}
{{- end }}

{{/* A liveness probe without a startup probe restarts a slow start: (dict "name" <values path> "values" <values>). */}}
{{- define "baukit-app.assertStartupProbe" -}}
{{- if and .values.livenessProbe.enabled (not .values.startupProbe.enabled) -}}
{{- fail (printf "%s.startupProbe.enabled=false needs %s.livenessProbe.enabled=false" .name .name) -}}
{{- end -}}
{{- end }}

{{/* Render an IntOrString value, quoting percentages. */}}
{{- define "baukit-app.intOrPercent" -}}
{{- if kindIs "string" . }}{{ . | quote }}{{ else }}{{ . }}{{ end -}}
{{- end }}
