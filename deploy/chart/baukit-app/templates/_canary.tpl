{{/* Name of the Service and the HTTPRoute that Flagger writes. The route splits traffic between <fullname>-api-primary and -canary. */}}
{{- define "baukit-app.canaryServiceName" -}}
{{- printf "%s-api" (include "baukit-app.fullname" .) -}}
{{- end }}

{{/* Address of the Prometheus API that the chart's MetricTemplates query. */}}
{{- define "baukit-app.canaryPrometheusAddress" -}}
{{- default (printf "http://tenant-metrics-proxy.%s.svc.cluster.local:8080" .Release.Namespace) .Values.canary.prometheusAddress -}}
{{- end }}

{{/* Literal Flagger template placeholder, which Helm must not expand. */}}
{{- define "baukit-app.flaggerInterval" -}}
{{ "{{" }} interval {{ "}}" }}
{{- end }}

{{/* Label matchers for the API canary series. */}}
{{- define "baukit-app.canarySelector" -}}
product="{{ include "baukit-app.labelValue" .Values.product }}", service="{{ include "baukit-app.labelValue" .Values.product }}-api", environment="{{ .Values.deploymentEnvironment }}", rollout="canary"
{{- end }}

{{/* Refuse values that Flagger would ignore. */}}
{{- define "baukit-app.assertCanaryValues" -}}
{{- if not .Values.route.enabled -}}
{{- fail "canary.enabled needs route.enabled=true, because Flagger writes the HTTPRoute from route.hosts" -}}
{{- end -}}
{{- if and (gt (int .Values.api.replicas) 1) (not .Values.autoscaling.enabled) -}}
{{- fail "canary.enabled ignores api.replicas: Flagger runs one primary pod unless the HPA sets the count, so set autoscaling.enabled=true or api.replicas=1" -}}
{{- end -}}
{{- if .Values.route.rateLimitMiddleware -}}
{{- fail "canary.enabled cannot apply route.rateLimitMiddleware: Flagger puts no Middleware on the HTTPRoute it writes" -}}
{{- end -}}
{{- end }}

{{/* Name of the loadtester that sends requests to the canary pods. */}}
{{- define "baukit-app.loadtesterName" -}}
{{- printf "%s-loadtester" (include "baukit-app.fullname" .) -}}
{{- end }}

{{/* Port of the loadtester pods. deploy/platform/flagger/network-policy.yaml admits Flagger to this port only. */}}
{{- define "baukit-app.loadtesterPort" -}}
8080
{{- end }}

{{/* Selector labels of the loadtester. Without the release's app.kubernetes.io/name, the policies with additionalIngress and additionalEgress leave it out. */}}
{{- define "baukit-app.loadtesterSelectorLabels" -}}
app.kubernetes.io/name: loadtester
app.kubernetes.io/instance: {{ .Release.Name }}
baukit.dev/process: loadtester
{{- end }}

{{/* Labels of the loadtester resources. */}}
{{- define "baukit-app.loadtesterLabels" -}}
helm.sh/chart: {{ include "baukit-app.chart" . }}
{{ include "baukit-app.loadtesterSelectorLabels" . }}
app.kubernetes.io/component: loadtester
app.kubernetes.io/part-of: {{ include "baukit-app.labelValue" .Values.product }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
baukit.dev/product: {{ include "baukit-app.labelValue" .Values.product }}
{{- end }}

{{/* Time limit of one traffic webhook: canary.metrics.interval of requests plus 30s. Go adds up the terms of a duration such as 1m30s. */}}
{{- define "baukit-app.trafficTimeout" -}}
{{- printf "%s30s" .Values.canary.metrics.interval -}}
{{- end }}

{{/* Canary webhook that sends requests for one metrics window and answers when they are done: (dict "root" $ "name" <name> "type" <hook>). hey exits 0 whatever the canary answers. The pre-rollout hook therefore reads its report and fails unless every answer is 2xx, and during the rollout a 5xx reaches the metric checks. */}}
{{- define "baukit-app.trafficWebhook" -}}
{{- $root := .root -}}
{{- $traffic := $root.Values.canary.traffic -}}
- name: {{ .name }}
  type: {{ .type }}
  url: http://{{ include "baukit-app.loadtesterName" $root }}.{{ $root.Release.Namespace }}.svc.cluster.local/
  timeout: {{ include "baukit-app.trafficTimeout" $root }}
  metadata:
    type: bash
    logCmdOutput: "true"
    cmd: >-
      hey -z {{ $root.Values.canary.metrics.interval }} -c 1 -q {{ $traffic.requestsPerSecond }} -t 10 -disable-keepalive
      'http://{{ include "baukit-app.canaryServiceName" $root }}-canary.{{ $root.Release.Namespace }}.svc.cluster.local:{{ $root.Values.service.port }}{{ $traffic.path }}'
      {{- if eq .type "pre-rollout" }}
      | awk '{ print } /^ +\[[0-9]+\]/ { if (/^ +\[2[0-9][0-9]\]\t[0-9]+ responses$/) good = 1; else bad = 1 } END { exit bad || !good }'
      {{- end }}
{{- end }}

{{/* Refuse a loadtester that no Canary calls. */}}
{{- define "baukit-app.assertTrafficValues" -}}
{{- if not .Values.canary.enabled -}}
{{- fail "canary.traffic.enabled needs canary.enabled=true, because only the Canary's webhooks start the traffic" -}}
{{- end -}}
{{- end }}
