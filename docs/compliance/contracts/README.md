# Contract templates

> These are templates, not legal advice. Have a lawyer review each one for your product and
> jurisdiction before you sign it.

Business customers ask a product for the same three documents again and again. Baukit keeps one
template of each here:

| Template | When a customer asks for it |
|---|---|
| [Data processing agreement](dpa.md) | Every customer whose personal data the product processes (GDPR Art. 28). |
| [DORA exit and audit annex](dora-exit-and-audit-annex.md) | Financial entities that use the product as an ICT service (DORA Art. 28 to 30). |
| [HIPAA business associate agreement](hipaa-baa.md) | US covered entities whose protected health information the product handles. |

## How a product uses them

1. Copy the templates into the product, for example to `docs/contracts/`. Keep them in the repo so
   changes go through review like code.
2. Fill the product fields once: every `{{product.*}}` placeholder names something that is the
   same for all customers, such as the legal entity or the support address.
3. Run `baukit compliance render`. The DPA's TOM annex is `compliance/generated/tom.md`, and its
   subprocessor annex is `compliance/generated/subprocessors.md`. Attach the rendered files as
   they stand on the signing date, so the annex matches the code the customer gets.
4. For each customer, fill the `{{customer.*}}` placeholders in a copy and sign that copy. Signed
   copies hold customer details, so store them outside the repository.

A placeholder that is still in a signed copy is a mistake. `grep -n '{{' <file>` before you send
one.

## Placeholders

| Placeholder | Filled | Meaning |
|---|---|---|
| `{{product.entity}}` | once per product | Legal name and address of the company that runs the product. |
| `{{product.name}}` | once per product | Product name as the customer knows it. |
| `{{product.security_contact}}` | once per product | Address for security incidents; the same one as in `SECURITY.md`. |
| `{{product.privacy_contact}}` | once per product | Data protection officer or privacy contact. |
| `{{product.hosting_location}}` | once per product | Countries where the product stores and processes data. |
| `{{product.rto}}`, `{{product.rpo}}` | once per product | The `[continuity]` values from `baukit.toml`. |
| `{{customer.entity}}` | per customer | Legal name and address of the customer. |
| `{{customer.contact}}` | per customer | The customer's contact for notices under the agreement. |
| `{{customer.data_subjects}}`, `{{customer.data_categories}}` | per customer | Who the data is about and which categories, taken from the record of processing for the features the customer uses. |
| `{{customer.term}}`, `{{customer.notice_period}}` | per customer | Contract term and notice period. |
| `{{customer.function_classification}}` | per customer | DORA: whether the financial entity treats the service as supporting a critical or important function. |
| `{{customer.availability_target}}`, `{{customer.reporting_interval}}`, `{{customer.transition_period}}` | per customer | DORA: agreed availability, service level reporting interval and exit transition period. |
| `{{customer.breach_notice_days}}`, `{{customer.cure_period}}` | per customer | HIPAA: breach notice deadline (60 days at most) and the cure period before termination. |
| `{{customer.governing_law}}` | per customer | Law and courts that govern the agreement. |
| `{{customer.date}}`, `{{customer.signatories}}` | per customer | Signing date and the people who sign. |
