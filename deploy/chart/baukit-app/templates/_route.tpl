{{/* Listener of the product Gateway, by default the one named after the release namespace. Takes (dict "root" $ "sectionName" name). */}}
{{- define "baukit-app.parentRef" -}}
name: {{ .root.Values.route.parentRef.name | default .root.Release.Namespace }}
namespace: {{ .root.Values.route.parentRef.namespace }}
sectionName: {{ .sectionName }}
{{- end }}

{{/* The paths of the API route as a JSON list of {path, pathType}. One route serves every host, so all hosts need the same paths. */}}
{{- define "baukit-app.routePaths" -}}
{{- $paths := (first .Values.route.hosts).paths -}}
{{- range .Values.route.hosts -}}
{{- if ne (toJson .paths) (toJson $paths) -}}
{{- fail "route.hosts must all list the same paths, because one HTTPRoute serves them" -}}
{{- end -}}
{{- end -}}
{{- $mcp := list -}}
{{- if .Values.mcp.enabled -}}
{{- range list "/mcp" "/.well-known/oauth-protected-resource" "/.well-known/oauth-protected-resource/mcp" -}}
{{- $mcp = append $mcp (dict "path" . "pathType" "Exact") -}}
{{- end -}}
{{- end -}}
{{- concat $mcp $paths | toJson -}}
{{- end }}

{{/* Filter that runs route.rateLimitMiddleware, a Traefik Middleware in the release namespace. */}}
{{- define "baukit-app.routeFilters" -}}
{{- with .Values.route.rateLimitMiddleware -}}
filters:
  - type: ExtensionRef
    extensionRef:
      group: traefik.io
      kind: Middleware
      name: {{ . }}
{{- end -}}
{{- end }}
