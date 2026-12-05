# Data processing agreement

> Template, not legal advice. Have a lawyer review it before use. Fill every `{{...}}`
> placeholder; see [the placeholder list](README.md#placeholders).

Between **{{customer.entity}}** ("controller") and **{{product.entity}}** ("processor"), for
the processing of personal data in {{product.name}}.

## 1. Subject and duration

1.1 The processor processes personal data for the controller only to provide {{product.name}}
under the main agreement dated {{customer.date}}.

1.2 This agreement runs as long as the processor processes personal data for the controller.

## 2. Nature, purpose and data

2.1 Purposes and categories follow the record of processing in Annex 3.

2.2 Data subjects: {{customer.data_subjects}}.

2.3 Categories of personal data: {{customer.data_categories}}.

2.4 Processing takes place in {{product.hosting_location}}. Any transfer outside the EU or EEA
happens only under Chapter V GDPR and is listed in Annex 2.

## 3. Instructions (Art. 28(3)(a) GDPR)

3.1 The processor processes the data only on documented instructions from the controller,
including on transfers to third countries, unless EU or member state law requires otherwise. In
that case the processor tells the controller before processing, unless that law forbids it.

3.2 The processor tells the controller at once if it thinks an instruction breaks data protection
law.

## 4. Confidentiality (Art. 28(3)(b))

The processor makes sure everyone who processes the data has committed to confidentiality or is
under a statutory duty of confidentiality.

## 5. Security of processing (Art. 28(3)(c), Art. 32)

5.1 The processor takes the technical and organisational measures in Annex 1.

5.2 Annex 1 is generated from the processor's control catalog (`baukit compliance render`, file
`tom.md`). The processor may update the measures as long as the overall level of protection does
not drop, and gives the controller the current version on request.

## 6. Subprocessors (Art. 28(2) and (4))

6.1 The controller authorises the subprocessors in Annex 2 (generated file `subprocessors.md`).

6.2 The processor informs the controller at least {{customer.notice_period}} before adding or
replacing a subprocessor. The controller may object on reasonable data protection grounds within
that period.

6.3 The processor binds each subprocessor by contract to the same data protection obligations as
this agreement and stays liable for it.

## 7. Data subject rights (Art. 28(3)(e))

The processor helps the controller answer requests from data subjects. The product has an export
route and an erasure path for every table holding personal data (Annex 3 lists them), so the
controller can serve most requests directly.

## 8. Assistance and breaches (Art. 28(3)(f), Art. 33 and 34)

8.1 The processor helps the controller meet Articles 32 to 36, taking into account the nature of
the processing and the information available to it.

8.2 The processor notifies {{customer.contact}} of a personal data breach without undue delay and
no later than 24 hours after it becomes aware of it, with the information Article 33(3) asks for
as far as it is known, and sends the rest as it becomes available. Notices come from
{{product.security_contact}}.

## 9. End of processing (Art. 28(3)(g))

At the end of the services the processor, at the controller's choice, returns the personal data
through the export routes in Annex 3 or deletes it, and deletes existing copies unless law
requires storage. Backups expire under the retention in Annex 1.

## 10. Audits (Art. 28(3)(h))

10.1 The processor makes available all information needed to show compliance with Article 28 and
allows audits, including inspections, by the controller or an auditor it mandates.

10.2 The parties agree the date and scope of an on-site audit at least {{customer.notice_period}}
in advance. Current certifications or audit reports count as evidence where they cover the
question.

## 11. Final provisions

11.1 Governing law: {{customer.governing_law}}.

11.2 The processor's data protection contact is {{product.privacy_contact}}.

11.3 If this agreement and the main agreement conflict on data protection, this agreement wins.

Signed on {{customer.date}} by {{customer.signatories}}.

## Annexes

| Annex | Content | Source |
|---|---|---|
| 1 | Technical and organisational measures | `compliance/generated/tom.md` from `baukit compliance render` |
| 2 | Authorised subprocessors | `compliance/generated/subprocessors.md` |
| 3 | Record of processing: purposes, categories, retention, erasure and export | `compliance/generated/record-of-processing.md` |
