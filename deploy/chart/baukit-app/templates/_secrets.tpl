{{/* "true" when the processes read their secrets from mounted files instead of env. */}}
{{- define "baukit-app.secretFiles" -}}
{{- if eq .Values.config.secretDelivery "files" }}true{{ end -}}
{{- end }}

{{/* Directory of the projected ServiceAccount token; no secret file lives there. */}}
{{- define "baukit-app.projectedTokenDir" -}}
/var/run/secrets/baukit/serviceaccount
{{- end }}

{{- define "baukit-app.secretsDir" -}}
/etc/baukit/secrets
{{- end }}

{{/* Secret keys the chart maps to configuration keys: (dict "root" $ "process" <name>). */}}
{{- define "baukit-app.secretEntries" -}}
{{- $values := .root.Values -}}
{{- $entries := list -}}
{{- $direct := $values.backing.postgres.shared.directUrlSecretRef -}}
{{- $url := $values.backing.postgres.dedicated.urlSecretRef -}}
{{- if eq .process "migrate" -}}
{{- $url = dig "urlSecretRef" (dict "name" "") (include "baukit-app.postgresMigration" .root | fromYaml) -}}
{{- end -}}
{{- if and $url.name (or (eq .process "migrate") (eq (include "baukit-app.postgresMode" .root) "dedicated")) -}}
{{- $entries = append $entries (dict "name" "DATABASE__URL" "secret" $url.name "key" $url.key) -}}
{{- else if eq (include "baukit-app.postgresMode" .root) "dedicated" -}}
{{- $cluster := include "baukit-app.postgresClusterName" .root -}}
{{- $entries = append $entries (dict "name" "DATABASE__URL" "secret" (printf "%s-app" $cluster) "key" "uri") -}}
{{- else if include "baukit-app.postgresDirect" . -}}
{{- $entries = append $entries (dict "name" "DATABASE__URL" "secret" $direct.name "key" $direct.key) -}}
{{- end -}}
{{- with include "baukit-app.postgresLogin" . | fromYaml -}}
{{- $entries = append $entries (dict "name" "DATABASE__CREDENTIALS__USERNAME" "secret" .secret "key" "username") -}}
{{- if eq .method "client_certificate" -}}
{{- $entries = append $entries (dict "name" "DATABASE__CREDENTIALS__CERT" "secret" .secret "key" "tls.crt") -}}
{{- $entries = append $entries (dict "name" "DATABASE__CREDENTIALS__KEY" "secret" .secret "key" "tls.key") -}}
{{- else -}}
{{- $entries = append $entries (dict "name" "DATABASE__CREDENTIALS__PASSWORD" "secret" .secret "key" "password") -}}
{{- end -}}
{{- end -}}
{{- $root := $values.dataKeys.rootKeySecretRef -}}
{{- if and $root.name (has .process (list "api" "worker")) -}}
{{- $key := required "dataKeys.rootKeySecretRef.key is required" $root.key -}}
{{- $entries = append $entries (dict "name" "DATA_KEYS__ROOT_KEY" "secret" $root.name "key" $key) -}}
{{- with $root.previousKey -}}
{{- $entries = append $entries (dict "name" "DATA_KEYS__PREVIOUS_ROOT_KEY" "secret" $root.name "key" .) -}}
{{- end -}}
{{- end -}}
{{- $receiver := $values.platform.receiverSecretRef -}}
{{- if and $receiver.name (or (eq .process "api") (include "baukit-app.secretFiles" .root)) -}}
{{- $key := required "platform.receiverSecretRef.key is required" $receiver.key -}}
{{- $entries = append $entries (dict "name" "PLATFORM__RECEIVER_SECRET" "secret" $receiver.name "key" $key) -}}
{{- with $receiver.previousKey -}}
{{- $entries = append $entries (dict "name" "PLATFORM__PREVIOUS_RECEIVER_SECRET" "secret" $receiver.name "key" .) -}}
{{- end -}}
{{- end -}}
{{- toYaml $entries -}}
{{- end }}

{{/* Existing Secrets one process gets: those of every process, then its own: (dict "root" $ "process" <name>). */}}
{{- define "baukit-app.existingSecretRefs" -}}
{{- $section := eq .process "migrate" | ternary "migration" .process -}}
{{- $refs := concat .root.Values.config.existingSecretRefs (index .root.Values $section).existingSecretRefs -}}
{{- toYaml $refs -}}
{{- end }}

{{/* envFrom references to existing Secrets; never secret values: (dict "root" $ "process" <name>). */}}
{{- define "baukit-app.envFrom" -}}
{{- $refs := include "baukit-app.existingSecretRefs" . | fromYamlArray -}}
{{- if and $refs (not (include "baukit-app.secretFiles" .root)) -}}
envFrom:
{{- range $refs }}
  {{- if .items }}
  {{- fail (printf "existingSecretRefs entry %s has items, which need config.secretDelivery=files" .name) }}
  {{- end }}
  - secretRef:
      name: {{ required "existingSecretRefs[].name is required" .name }}
      {{- if hasKey . "optional" }}
      optional: {{ .optional }}
      {{- end }}
{{- end }}
{{- end -}}
{{- end }}

{{/* Projected sources of the secrets volume; a later source wins a shared file name, so mapped keys come last. */}}
{{- define "baukit-app.secretSources" -}}
{{- if include "baukit-app.secretFiles" .root -}}
{{- $prefix := include "baukit-app.envPrefix" .root -}}
{{- range include "baukit-app.existingSecretRefs" . | fromYamlArray }}
- secret:
    name: {{ required "existingSecretRefs[].name is required" .name | quote }}
    {{- if hasKey . "optional" }}
    optional: {{ .optional }}
    {{- end }}
    {{- with .items }}
    items:
      {{- range . }}
      - key: {{ .key | quote }}
        path: {{ .path | quote }}
      {{- end }}
    {{- end }}
{{- end }}
{{- $entries := include "baukit-app.secretEntries" . | fromYamlArray }}
{{- $names := list }}
{{- range $entries }}
{{- $names = append $names .secret | uniq }}
{{- end }}
{{- range $name := $names }}
- secret:
    name: {{ $name | quote }}
    items:
      {{- range $entries }}
      {{- if eq .secret $name }}
      - key: {{ .key | quote }}
        path: {{ printf "%s__%s" $prefix .name }}
      {{- end }}
      {{- end }}
{{- end }}
{{- end -}}
{{- end }}

{{/*
Name of the secrets volume. A key that a Secret lacks keeps the pod in ContainerCreating, and the
kubelet's event names the volume and the key but not the Secret, so the volume carries its name.
*/}}
{{- define "baukit-app.secretVolumeName" -}}
{{- $login := include "baukit-app.postgresLogin" . | fromYaml -}}
{{- printf "baukit-secrets-%s" (default "" $login.secret) | replace "." "-" | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{- define "baukit-app.secretVolumeMount" -}}
{{- if include "baukit-app.secretSources" . -}}
- name: {{ include "baukit-app.secretVolumeName" . }}
  mountPath: {{ include "baukit-app.secretsDir" .root }}
  readOnly: true
{{- end -}}
{{- end }}

{{/* World-readable inside the pod: the files belong to root and the container runs as another user. */}}
{{- define "baukit-app.secretVolume" -}}
{{- $name := include "baukit-app.secretVolumeName" . -}}
{{- with include "baukit-app.secretSources" . -}}
- name: {{ $name }}
  projected:
    defaultMode: 0444
    sources:
      {{- . | trim | nindent 6 }}
{{- end -}}
{{- end }}

{{- define "baukit-app.projectedTokenVolumeMount" -}}
{{- if .Values.serviceAccount.projectedToken.enabled -}}
- name: baukit-serviceaccount-token
  mountPath: {{ include "baukit-app.projectedTokenDir" . }}
  readOnly: true
{{- end -}}
{{- end }}

{{- define "baukit-app.projectedTokenVolume" -}}
{{- with .Values.serviceAccount.projectedToken -}}
{{- if .enabled -}}
- name: baukit-serviceaccount-token
  projected:
    defaultMode: 0444
    sources:
      - serviceAccountToken:
          path: token
          audience: {{ required "serviceAccount.projectedToken.audience is required" .audience | quote }}
          expirationSeconds: {{ .expirationSeconds }}
{{- end -}}
{{- end -}}
{{- end }}
