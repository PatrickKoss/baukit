# BSI C5:2026 complementary customer criteria

C5:2026 audits a cloud provider, but it also names criteria the cloud customer has to meet for the
provider's controls to work. A product built on baukit is in that customer role twice. Its operator
rents servers, storage and networks from a hosting provider (the `deploy/platform/hcloud` overlay
targets Hetzner Cloud), and the product's own business customers may in turn ask for the product's
answers when they run their C5 evaluation.

This page answers each complementary customer criterion once for every baukit product. A row says
which baukit control covers the criterion (`BK-nn` in [`compliance/controls.toml`](../../compliance/controls.toml)),
what the operator still has to do, or both. Product controls (`APP-nn`) go in the product's own
catalog and render next to these.

## Source

The criterion list comes from the sheet "Complementary Customer Criteria" in the BSI's
C5:2026 Evaluation Guideline (`C5_2026_Evaluation_Guideline.xlsx`, published on the
[C5:2026 page](https://www.bsi.bund.de/EN/Themen/Unternehmen-und-Organisationen/Informationen-und-Empfehlungen/Empfehlungen-nach-Angriffszielen/Cloud-Computing/Kriterienkatalog-C5/C5_2025/C5_2025_node.html)
and read on 2026-12-03). That sheet marks 60 of the catalog's criteria as carrying a
complementary criterion for the customer. The summaries below are our own short paraphrases, not
the BSI wording. Read the full text in the guideline before you cite a criterion to an auditor.
The catalog itself (`C5_2026.html`) was not checked line by line, so criterion titles follow the
guideline.

The existing `c5` framework in the catalog still cites C5:2020 clauses (`BCM-02` to `BCM-04` on
BK-17). Those IDs exist in C5:2026 too, but the mapping moves to a C5:2026 framework entry only
after someone checks each provider criterion against the catalog.

## Who does what

- **baukit** means a control in the catalog enforces it in every product by default.
- **operator** means the company running the product has to do it. Baukit cannot, because the
  criterion is about contracts, people or the operator's own risk decisions.
- **both** means baukit supplies the mechanism or evidence and the operator still owns a decision
  or a contract clause.

## Organisation, policies and assets

| Criterion | What the customer has to do | Who | Baukit answer |
|---|---|---|---|
| OIS-03 | Define responsibilities, cooperation duties and incident reporting interfaces from the provider contract. | both | BK-07 gives the incident runbook with every reporting clock. The operator names contacts and fills the provider contract; the [DPA template](contracts/dpa.md) holds the clauses for the product's own customers. The product's generated `docs/architecture.md` names the operator, the identity provider and every egress recipient with its role. |
| SP-03 | Get the provider's policy exceptions and manage the resulting risk. | operator | Read the provider's C5 report section on exceptions each year and record the decision. |
| AM-09 | Set the protection need of data in the service and protect it accordingly. | both | `data-inventory.toml` classifies every column, `baukit check data-inventory` fails on an unclassified one, and the record of processing lists the result. BK-09 and BK-11 protect the data. The operator sets the protection need per category. |

## Availability, capacity and backups

| Criterion | What the customer has to do | Who | Baukit answer |
|---|---|---|---|
| PS-02 | Check that the provider's redundancy model and its evidence meet your availability needs. | operator | Compare the provider's zone and redundancy statement with `[continuity]` in `baukit.toml` (BK-17). |
| OPS-01 | Plan capacity needs and write them into the provider SLA; review them. | operator | Resource requests and limits are enforced per workload (BK-13), which gives the numbers to plan with. |
| OPS-02 | Monitor that the provider delivers the agreed resources and tell it about deviations. | both | The observability stack in `deploy/observability-platform` alerts on node and volume capacity. The operator owns the escalation to the provider. |
| OPS-03 | Manage and monitor resources in your own area. | baukit | BK-13 requires resource requests, limits and probes at admission. |
| OPS-06 | Make sure the provider contract on backup scope, frequency and retention fits business needs from the BIA. | both | BK-14 backs up PostgreSQL continuously; BK-17 states RTO and RPO. The operator checks the provider's volume snapshot terms against them. |
| OPS-07 | Monitor backups in your own area. | baukit | BK-14 runs a scheduled restore job that reports its result. |
| OPS-08 | Ask the provider for restore test results and fold them into your emergency plans. | both | BK-14 and BK-17 test our own restores. The operator requests the provider's results and links them in the disaster recovery runbook. |

## Logging, monitoring and vulnerabilities

| Criterion | What the customer has to do | Who | Baukit answer |
|---|---|---|---|
| OPS-05 | Run malware detection on the layers you are responsible for. | both | Images are built from pinned, scanned bases (BK-01) and signed (BK-03, BK-04); Falco runs in the platform (`deploy/platform/falco`). The operator decides whether that meets its malware policy for the nodes. |
| OPS-10 | Log and monitor security and availability events in your layers. | baukit | Every request is traced and logged through baukit-telemetry with redaction (BK-12); platform alerts cover availability. |
| OPS-11 | Contract the permitted uses of provider-derived data and check them. | operator | Settle this in the provider contract. For the product's own customers the [DPA template](contracts/dpa.md) covers it. |
| OPS-14 | Decide whether you need the provider's log data about you and request it. | operator | Record the decision in the operator's ISMS. |
| OPS-15 | Assign unique user IDs so incidents can be analysed. | baukit | Users come from the identity provider with a stable subject; logs carry it as a pseudonymous id, never a token (BK-11, BK-12). |
| OPS-18 | Check your own components for vulnerabilities and fix them. | baukit | BK-01 scans dependencies on every change and fails on expired ignores; BK-02 publishes SBOM and VEX. |
| OPS-25 | Scan your components, including container images, and use secure base images. | baukit | BK-01, BK-02 and BK-04: scanned dependencies, an SBOM per image, and admission only for signed images. |
| OPS-26 | Harden your layers to accepted standards based on a risk assessment. | both | BK-13 admission policies, BK-15 for CI. The operator documents the risk assessment behind the profile. |
| OPS-31 | Use the provider's separation features so separation risks fit the protection need. | both | BK-13 requires a network policy per namespace; BK-09 separates tenants in SQL. The operator chooses dedicated or shared provider resources. |

## Identity, keys and cryptography

| Criterion | What the customer has to do | Who | Baukit answer |
|---|---|---|---|
| IDM-07 | Get the full list of cases where the provider can read your data unencrypted, and answer its access requests on time. | operator | Settle with the hosting provider. Baukit encrypts stored integration credentials (credential vault, AES-256-GCM); other data at rest relies on the provider's volume encryption. |
| CRY-02 | Assess the impact when the provider announces changes to its cryptography. | both | The `[[crypto]]` entries in the catalog list every algorithm baukit uses with its post-quantum rating, which is the inventory such an assessment starts from. See [post-quantum readiness](#post-quantum-readiness). |
| CRY-04 | Transmit data over encrypted connections in your layers. | baukit | The ingress requires TLS (`require-ingress-tls` policy, BK-13); outbound calls go through baukit-egress over TLS (BK-10). |
| CRY-05 | Encrypt data at rest in your layers according to its protection need. | both | Credentials are encrypted by baukit (BK-11). Database volumes depend on the provider's disk encryption; the operator confirms it is on. |
| CRY-08 | Use proper identity checks for provider-issued certificates and pick trusted external CAs. | both | cert-manager issues ingress certificates from the configured ACME CA. The operator chooses the CA. |
| CRY-18 | Keep your key management compatible with an external KMS you use. | operator | Not used by default. Applies only if the operator adds an external KMS. |
| CRY-19 | Contract secure handling, logging and access control for customer-managed keys. | operator | Not used by default. Applies only if the operator brings its own keys to the provider. |
| PSS-05 | Use the offered authentication per your IAM rules, including MFA for container hosts and registries. | both | Users authenticate through OIDC (baukit-auth); MFA is a Keycloak realm setting the operator enables. Registry and node access are the operator's. |
| PSS-06 | Use session protection and set session timeouts per your ISMS. | both | baukit-auth verifies token expiry on every request. The operator sets session lifetimes in the identity provider. |
| PSS-07 | Use strong passwords and protect credentials, including for VMs and containers. | both | BK-11 keeps secrets out of the repository and logs. Password policy lives in the identity provider. |
| PSS-08 | Use the roles framework, approve grants and review them regularly. | operator | Baukit enforces owner scoping (BK-09). Granting and reviewing admin roles is an operator process. |
| PSS-09 | Check your components for vulnerabilities (this is the guideline's text for this criterion). | baukit | Same as OPS-18 and OPS-25. |

## Network and interfaces

| Criterion | What the customer has to do | Who | Baukit answer |
|---|---|---|---|
| COS-01 | Detect and respond to network attacks and DDoS in your layers. | both | BK-08 rate-limits every route. Volumetric DDoS protection is the hosting provider's; the operator confirms it is in the contract. |
| COS-03 | Design, configure and document your virtual networks to your requirements. | both | BK-13 requires network policies; the product's generated `docs/architecture.md` documents the layout in its container view and network policy table. The operator documents the provider network. |
| COS-04 | Control access at the perimeter of your virtual networks. | both | Traefik is the only ingress and egress is allowlisted (BK-10). The product's generated `docs/architecture.md` lists every host and recipient that crosses the perimeter. Provider firewalls are the operator's. |
| COS-06 | Segment traffic in your layers by your security requirements. | baukit | BK-13 network policy per namespace. The container view in the product's generated `docs/architecture.md` groups the containers by trust zone. |
| COS-08 | Protect data sent to the service against tampering and redirection. | baukit | TLS on ingress (CRY-04); webhooks are signed with HMAC-SHA256. |
| PI-01 | Check the provider's interfaces fit your protection need before use and after changes. | operator | Applies to the hosting provider API. The product's own API is described by its committed OpenAPI document. |
| PI-02 | Get your data back at contract end through the agreed interface and store it lawfully. | both | Every personal table has an export route (`baukit check data-inventory`); database dumps come from the backups (BK-14). See the [DORA exit annex](contracts/dora-exit-and-audit-annex.md). |
| PI-03 | Identify legal storage and deletion rules and start deletion accordingly. | both | Every personal table has an erasure path and a retention in `data-inventory.toml`. The operator sets retention to its legal duties. |
| PSS-10 | Validate new or changed SDN features before use. | operator | Applies to provider network features. |
| PSS-11 | Make your VM and container images meet your ISMS and act on integrity checks. | baukit | BK-03 and BK-04 sign images and verify them at admission; BK-05 adds provenance. |
| PSS-12 | Pick processing regions that meet your requirements and your jurisdiction's law. | operator | Choose the provider region. The record of processing lists every recipient's location for the transfer review. |

## Change, incidents and continuity

| Criterion | What the customer has to do | Who | Baukit answer |
|---|---|---|---|
| DEV-07 | Test changes the contract asks you to test, on time and with qualified staff. | operator | Applies only where the provider contract gives the customer a test window. |
| DEV-10 | Have qualified staff approve changes where the contract requires your approval. | operator | Same as DEV-07. Baukit's own releases go through the testing then production promotion with signed digests (BK-03). |
| SSO-05 | Stay informed about the provider's subservice organisations and monitor them as needed. | both | The generated `subprocessors.md` lists the product's own subprocessors. The operator reviews the provider's list. |
| OPS-24 | Receive the provider's notices on incidents that affect you and pass them to the responsible team. | both | BK-07 runbook. The operator registers its security contact with the provider. |
| SIM-01 | Receive provider incident notices and route them to the team that handles them. | both | BK-07 runbook. The operator registers its security contact with the provider. |
| SIM-04 | Receive notices on incidents and their resolution and route them on time. | both | Same as SIM-01. |
| SIM-05 | Report security events the provider has to handle to designated staff in time. | both | Alerts route through the observability stack; BK-07 names the clocks. The operator names the people. |
| SIM-06 | Feed lessons from provider incidents into your ISMS. | operator | Record them in the incident runbook's follow-up step. |
| BCM-02 | Cover provider and service failure scenarios in your business impact analysis. | both | BK-17 states RTO and RPO; the disaster recovery runbook covers cluster and database loss. The operator writes the BIA. |
| BCM-03 | Plan continuity from the BIA and check the provider's availability and data loss fit your own. | both | BK-17 records the objectives in `baukit.toml` and fails a backend product without them. |
| BCM-04 | Review, test and exercise continuity measures with the provider and use its test results. | both | BK-17's failover and restore tests measure RTO and RPO on every platform run. Exercises with the provider are the operator's. |

## Audits, investigations and guidance

| Criterion | What the customer has to do | Who | Baukit answer |
|---|---|---|---|
| COM-02 | Respond to findings from audits, and use any agreed audit rights as you need. | operator | For the product's own customers, the [DORA annex](contracts/dora-exit-and-audit-annex.md) grants the audit rights. |
| INQ-01 | Weigh government data requests in your risk management before using the service. | operator | Part of the provider selection. |
| INQ-02 | Receive and legally assess the provider's notices about such requests. | operator | Name a legal contact with the provider. |
| INQ-04 | Minimise possible disclosure and decide if the risk is acceptable for the data. | both | Data minimisation follows from `data-inventory.toml`; the decision is the operator's. |
| PSS-01 | Turn the provider's guidance into your own configuration rules and check them. | both | Baukit's guide and `baukit check` turn its own guidance into enforced rules. The operator does the same for the provider's guidance. |
| PSS-03 | Feed provider vulnerability notices into your risk management. | both | BK-01 and BK-06 handle vulnerabilities in the product. The operator subscribes to provider advisories. |
| PSS-04 | Turn on and configure the service's error handling and logging. | baukit | Logging and tracing are on in every product (BK-12). |

## Post-quantum readiness

C5:2026 adds post-quantum cryptography to the provider criteria. Baukit keeps its answer in the
catalog: every place baukit uses cryptography is a `[[crypto]]` entry in
`compliance/controls.toml` with the algorithm, the file that calls it, a `quantum` rating
(`resistant`, `hybrid` or `vulnerable`) and a plan. `baukit check compliance` fails when the file
is gone, a named control does not exist, a name repeats, or the rating is not one of the three.

In short: outbound TLS already negotiates the hybrid X25519MLKEM768 key exchange, so recorded
traffic is protected. All symmetric uses (HMAC-SHA256, AES-256-GCM, SHA-256) need no change.
Signatures are the open item: token verification, suite tickets, data subject receipts and
image signing still use RSA, ECDSA or Ed25519. Receipts move first because they are evidence
kept for years; the others are short-lived and move when the identity provider, cosign and
Kyverno support ML-DSA.
