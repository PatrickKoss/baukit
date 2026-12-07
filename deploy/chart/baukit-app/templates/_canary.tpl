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
