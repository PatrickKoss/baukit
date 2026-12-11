# Incident response

This runbook covers a security incident or an actively exploited vulnerability in baukit or in a
product built on it. Three laws can start a clock at the same moment. Run them side by side: the
earliest deadline sets the pace, and one incident often needs reports under all three.

Every clock starts when you become aware of the event, not when it happened. Write that time down
first, in UTC, in the incident log.

## The three clocks

| Step | CRA Article 14, vulnerability | CRA Article 14, severe incident | GDPR Article 33 and 34 | BSIG section 32 |
|---|---|---|---|---|
| Applies to | manufacturer of a product with digital elements, for an actively exploited vulnerability in it | manufacturer, for a severe incident with an impact on the security of the product | controller, for a personal data breach unless it is unlikely to result in a risk to people | besonders wichtige and wichtige Einrichtungen, for an erheblicher Sicherheitsvorfall |
| Report to | coordinating CSIRT and ENISA at once, through the single reporting platform (Art. 14(1), Art. 16) | same (Art. 14(3)) | competent supervisory authority (Art. 33(1), Art. 55) | joint reporting office of BSI and BBK (section 32(1)) |
| First report | early warning within 24 hours (Art. 14(2)(a)) | early warning within 24 hours, saying whether unlawful or malicious acts are suspected (Art. 14(4)(a)) | notification without undue delay and, where feasible, within 72 hours; later than 72 hours only with the reasons for the delay (Art. 33(1)) | frühe Erstmeldung without undue delay, at the latest within 24 hours, saying whether unlawful or malicious acts or cross-border effects are suspected (section 32(1) no. 1) |
| Second report | vulnerability notification without undue delay, in any event within 72 hours (Art. 14(2)(b)) | incident notification without undue delay, in any event within 72 hours (Art. 14(4)(b)) | information the first notice lacked, in phases without undue further delay (Art. 33(4)) | Meldung within 72 hours with a first assessment of severity, impact and indicators of compromise (section 32(1) no. 2); interim report when BSI asks (no. 3) |
| Final report | no later than 14 days after a corrective or mitigating measure is available (Art. 14(2)(c)) | within one month after the incident notification (Art. 14(4)(c)) | no fixed final report | Abschlussmeldung at the latest one month after the 72-hour Meldung (section 32(1) no. 4) |
| People affected | inform impacted users, and all users where appropriate (Art. 14(8)) | same (Art. 14(8)) | tell data subjects without undue delay when the breach is likely to result in a high risk (Art. 34(1)) | no duty in section 32 itself |
| In force | reporting since 11 September 2026 (Art. 71(2)) | same | since 25 May 2018 | since the NIS2 implementation act took effect |

A processor tells its controller without undue delay (GDPR Art. 33(2)). A product that runs as a
processor for its customers sends the GDPR notice to them, not to the authority, and its contracts
usually set a shorter clock.

## First hour

1. Record the time of awareness in UTC and open an incident log. Every later entry gets a timestamp.
2. Name one incident lead. That person owns the clocks and sends every report.
3. Decide which clocks run, using the table above. If you cannot rule a clock out, treat it as
   running.
4. Contain: revoke leaked credentials, block the exploited path, and keep evidence (logs, images,
   database snapshots) before you change anything you cannot reproduce.
5. Set reminders for 20 hours, 68 hours and the final-report dates.

## Technical triage

When an alert started the incident, its runbook gives the first queries. Run them before you
change anything, so the incident log holds the state you found:

1. `baukit observe triage --alert ALERT` (or `--payload FILE` with the Alertmanager webhook body)
   runs the runbook's triage blocks and appends each query, its time range and a hash of the
   redacted result to `.observe/evidence.ndjson`. Copy that file into the incident log.
2. Note the first time each signal crossed its threshold. Widen `--window` up to `24h` to find it.
   That time bounds when the event happened. The clocks above still start at awareness.
3. Scope the blast radius from the alert labels and the results: which services, environments and
   tenants, and whether personal data left its store. The answer decides the GDPR clock.
4. Follow the runbook's `## Fix` only after step 1. A restart or rollback can destroy the evidence
   the reports need.

The results are redacted. Do not paste raw query output, logs or traces into the incident log or
a report; they can hold the personal data the GDPR notices describe. [Alert
triage](guide/triage.md) explains the triage blocks.

## Report templates

Each template lists what the law asks for. Fill every line; write "unknown yet" rather than
leaving a line out, and send the rest later.

### CRA early warning (24 hours)

```text
Manufacturer:            <legal name, contact>
Product and versions:    <product with digital elements, affected versions>
Type:                    actively exploited vulnerability | severe incident
Aware since (UTC):       <timestamp>
Member States affected:  <list, where known>
Malicious act suspected: yes | no | unknown   (severe incident only, Art. 14(4)(a))
Summary:                 <two sentences>
```

### CRA notification (72 hours)

```text
Reference:               <early warning reference>
Product and versions:    <...>
Nature of the issue:     <vulnerability or incident, exploitation or attack seen>
Corrective or mitigating measures taken:   <...>
Measures users can take:                   <...>
Sensitivity of the information:            <how widely ENISA may share it>
Initial assessment (incident):             <severity, impact>
```

### CRA final report (14 days after the fix, or one month after the incident notification)

```text
Reference:               <...>
Description:             <vulnerability or incident, severity and impact>
Root cause or threat:    <who exploited it and how, where known>
Security update or other measures made available: <versions, dates>
Cross-border impact:     <where known>
```

### GDPR notice to the supervisory authority (72 hours, Art. 33(3))

```text
Controller:              <legal name>
Contact point or DPO:    <name, email, phone>
Aware since (UTC):       <timestamp>; reasons for delay if past 72 hours
Nature of the breach:    <confidentiality | integrity | availability, what happened>
Data subjects:           <categories, approximate number>
Records:                 <categories, approximate number>
Likely consequences:     <...>
Measures taken or proposed, including mitigation: <...>
```

### GDPR notice to data subjects (Art. 34(2))

```text
What happened, in plain language.
The contact point where you can learn more: <name, email>.
The likely consequences for you.
What we did and what you can do now: <reset password, watch for phishing, ...>
```

### BSIG frühe Erstmeldung (24 hours, section 32(1) no. 1)

```text
Einrichtung:             <Name, Registrierungsnummer beim BSI>
Kenntnis seit (UTC):     <Zeitpunkt>
Erheblicher Sicherheitsvorfall: <Kurzbeschreibung>
Verdacht auf rechtswidrige oder böswillige Handlung: ja | nein | unbekannt
Grenzüberschreitende Auswirkungen möglich: ja | nein | unbekannt
```

### BSIG Meldung (72 hours, section 32(1) no. 2)

```text
Bezug:                   <Erstmeldung>
Bestätigung oder Aktualisierung der Erstmeldung: <...>
Erste Bewertung:         <Schweregrad, Auswirkungen>
Kompromittierungsindikatoren: <IPs, Hashes, Domains, falls vorhanden>
```

### BSIG Abschlussmeldung (one month, section 32(1) no. 4)

```text
Ausführliche Beschreibung: <Vorfall, Schweregrad, Auswirkungen>
Art der Bedrohung oder Ursache: <...>
Getroffene und laufende Abhilfemaßnahmen: <...>
Grenzüberschreitende Auswirkungen: <falls zutreffend>
```

## After the incident

Write a blameless review within two weeks: timeline, the clock dates you met or missed, what
detection would have caught it earlier, and the follow-up tasks with owners. Add a threat to
`docs/threat-model.md` when the incident crossed a boundary the model did not list.
