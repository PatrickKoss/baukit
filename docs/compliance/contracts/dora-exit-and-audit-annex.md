# DORA annex: service levels, exit and audit rights

> Template, not legal advice. Have a lawyer review it before use. Fill every `{{...}}`
> placeholder; see [the placeholder list](README.md#placeholders).

Annex to the agreement between **{{customer.entity}}** ("financial entity") and
**{{product.entity}}** ("ICT third-party service provider") for {{product.name}}. It covers the
contractual provisions of Regulation (EU) 2022/2554 (DORA) Article 30, the exit strategy of
Article 28(8) and the subcontracting questions of Article 29. Sections marked "critical or
important" apply only when the financial entity has classified the service as supporting a
critical or important function and says so in section 1.

## 1. Classification

The financial entity classifies the service as {{customer.function_classification}} ("critical
or important" or "other"). It tells the provider in writing if the classification changes.

## 2. Description of the service (Art. 30(2)(a) and (b))

2.1 The service is {{product.name}} as described in the main agreement. The provider may not
subcontract a part of the service that supports a critical or important function without the
financial entity's prior written consent, and lists all current subcontractors in Annex 2 of the
data processing agreement.

2.2 Data is processed and stored in {{product.hosting_location}}. The provider gives notice
{{customer.notice_period}} before changing a location.

## 3. Data protection, access, recovery and return (Art. 30(2)(c) and (d))

3.1 Availability, authenticity, integrity and confidentiality are protected by the measures in
Annex 1 of the data processing agreement.

3.2 On insolvency, resolution, discontinuation of the provider's business or end of the
agreement, the financial entity can get its data back in a readable format through the export
routes listed in the record of processing, and a full database export on request.

## 4. Service levels (Art. 30(2)(e), Art. 30(3)(a))

4.1 Availability target: {{customer.availability_target}} per calendar month.

4.2 Recovery objectives after a failure: recovery time {{product.rto}}, recovery point
{{product.rpo}}. The provider measures both in its failover and restore tests and shares the
latest results on request.

4.3 (critical or important) The provider reports on these targets {{customer.reporting_interval}}
and tells the financial entity without undue delay when a target is missed or is about to be.

## 5. Incidents (Art. 30(2)(f))

The provider helps the financial entity with any ICT incident related to the service at no extra
cost, or at the cost set in the main agreement. It notifies {{customer.contact}} of an incident
that affects the financial entity without undue delay, and early enough for the financial entity
to meet its own reporting deadlines under DORA Article 19.

## 6. Cooperation with authorities (Art. 30(2)(g))

The provider cooperates fully with the competent authorities and resolution authorities of the
financial entity, including persons they appoint.

## 7. Termination (Art. 30(2)(h), Art. 28(7))

7.1 The financial entity may terminate with {{customer.notice_period}} notice, and without notice
in the cases of Article 28(7): a significant breach of law or contract by the provider; a
circumstance found in monitoring that can change the performance of the service; weaknesses of
the provider's ICT risk management, in particular in how it keeps data secure; or when the
competent authority can no longer effectively supervise the financial entity because of the
agreement.

## 8. Security awareness and testing (Art. 30(2)(i), Art. 30(3)(c) and (d))

8.1 The provider takes part in the financial entity's ICT security awareness programmes and
digital operational resilience training where the financial entity asks.

8.2 (critical or important) The provider implements and tests business contingency plans and
keeps ICT security measures that give an appropriate level of security under the financial
entity's regulatory framework. Its disaster recovery runbook and restore tests are the evidence.

8.3 (critical or important) The provider takes part in and cooperates fully with the financial
entity's threat-led penetration testing under DORA Articles 26 and 27.

## 9. Access, inspection and audit (Art. 30(3)(e))

9.1 (critical or important) The financial entity, an appointed third party and the competent
authority have unrestricted rights of access, inspection and audit, and may take copies of
relevant documentation on site if it is critical to the provider's operations. The provider does
not hinder these rights by other agreements or policies.

9.2 The parties agree alternative assurance levels where other clients' rights are affected, such
as pooled audits or a recent independent audit report.

9.3 The provider supplies on request: the control catalog with its OSCAL component definition,
the SBOM and VEX of each release, the generated TOM document and the latest restore test
results.

## 10. Exit (Art. 28(8), Art. 30(3)(f))

10.1 (critical or important) On termination the provider keeps providing the service during a
transition period of {{customer.transition_period}} so the financial entity can move to another
provider or bring the service in-house without disruption and without lowering service quality.

10.2 During the transition the provider:

- exports all of the financial entity's data in a readable, documented format;
- hands over configuration the financial entity needs to run the service elsewhere;
- answers technical questions from the new provider;
- deletes the data after the financial entity confirms the export is complete, and confirms the
  deletion in writing.

10.3 The financial entity keeps its own exit plan. This section is the provider's side of it.

Signed on {{customer.date}} by {{customer.signatories}}.
