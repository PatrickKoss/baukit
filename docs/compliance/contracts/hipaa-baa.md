# HIPAA business associate agreement

> Template, not legal advice. Have a lawyer review it before use. Fill every `{{...}}`
> placeholder; see [the placeholder list](README.md#placeholders).

Between **{{customer.entity}}** ("covered entity") and **{{product.entity}}** ("business
associate") for {{product.name}}. Terms such as "protected health information" (PHI), "breach"
and "unsecured PHI" have the meaning given in 45 CFR Parts 160 and 164. Section references point
to 45 CFR 164.504(e)(2), which lists what this agreement has to contain.

## 1. Permitted uses and disclosures (164.504(e)(2)(i))

1.1 The business associate may use and disclose PHI only to provide {{product.name}} to the
covered entity under the main agreement, or as required by law.

1.2 The business associate does not use or disclose PHI in a way that would violate Subpart E of
Part 164 if the covered entity did it.

1.3 The business associate may use PHI for its own proper management and administration and to
meet its legal duties, under the conditions of 164.504(e)(4).

## 2. Obligations of the business associate (164.504(e)(2)(ii))

The business associate:

- (A) does not use or further disclose PHI other than this agreement permits or law requires;
- (B) uses appropriate safeguards and complies with Subpart C of Part 164 (the Security Rule) for
  electronic PHI. The safeguards are in Annex 1, generated from the control catalog;
- (C) reports to {{customer.contact}} any use or disclosure not provided for by this agreement,
  including breaches of unsecured PHI as 164.410 requires: without unreasonable delay and no
  later than {{customer.breach_notice_days}} calendar days after discovery (at most 60), and
  security incidents under 164.314(a)(2)(i)(C);
- (D) makes sure any subcontractor that handles PHI for it agrees in writing to the same
  restrictions and conditions, under 164.502(e)(1)(ii) and 164.308(b)(2);
- (E) makes PHI in a designated record set available for access under 164.524;
- (F) makes PHI available for amendment and includes amendments under 164.526;
- (G) keeps the information needed for an accounting of disclosures under 164.528;
- (H) where it carries out a covered entity obligation under Subpart E, complies with the
  requirements that apply to that obligation;
- (I) makes its internal practices, books and records on PHI available to the Secretary of HHS for
  determining compliance;
- (J) at termination, returns or destroys all PHI it still holds and keeps no copies; where that
  is not feasible, extends this agreement's protections to the remaining PHI and limits further
  use to the purposes that make return or destruction infeasible.

## 3. Product mapping

The product classifies PHI columns in `data-inventory.toml` with category `health`. The record of
processing lists them with their erasure path and export route, which serve items (E), (F) and
(J). Audit logging and access control come from the controls mapped to 164.312 in the catalog.

## 4. Term and termination (164.504(e)(2)(iii))

4.1 This agreement runs for {{customer.term}} and ends with the main agreement.

4.2 The covered entity may terminate the main agreement if it determines that the business
associate has violated a material term of this agreement and does not cure the violation within
{{customer.cure_period}}.

## 5. Miscellaneous

5.1 Governing law: {{customer.governing_law}}, unless federal law applies.

5.2 Any ambiguity is resolved in favour of a meaning that lets the covered entity comply with
HIPAA.

Signed on {{customer.date}} by {{customer.signatories}}.

## Annexes

| Annex | Content | Source |
|---|---|---|
| 1 | Administrative, physical and technical safeguards | `compliance/generated/tom.md` and the `hipaa` mappings in the control catalog |
| 2 | Subcontractors that handle PHI | `compliance/generated/subprocessors.md` |
