#!/bin/sh
# Validates the BAUKIT_WEB_* runtime values, then writes /runtime-config.json, index.html with its
# @NAME@ slots filled, and the CSP and opener policy includes for nginx. The nginx image runs this before it starts and stops when it exits non-zero.
set -eu

spec_file=${BAUKIT_RUNTIME_SPEC:-/etc/nginx/baukit-web/runtime-values.conf}
product_dir=${BAUKIT_PRODUCT_DIR:-/etc/nginx/baukit-web/product.d}
template_file=${BAUKIT_CSP_TEMPLATE:-/etc/nginx/baukit-web/csp-template.txt}
html_file=${BAUKIT_HTML_FILE:-/usr/share/nginx/html/index.html}
out_dir=${BAUKIT_RUNTIME_DIR:-/tmp/baukit-web}

newline='
'
url_pattern='^https?://([A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*|\[[0-9A-Fa-f:.]+\])(:[0-9]{1,5})?([/?#][A-Za-z0-9._~%!$&()*+=:@/?#-]*)?$'
host_pattern='^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*$'

fail() {
  printf 'baukit-web: %s\n' "$1" >&2
  exit 1
}

matches() {
  printf '%s\n' "$1" | grep -Eq "$2"
}

allow_http=${BAUKIT_WEB_ALLOW_HTTP:-false}
case $allow_http in
  true | false) ;;
  *) fail "BAUKIT_WEB_ALLOW_HTTP must be true or false" ;;
esac

origin_of() {
  scheme=${1%%://*}
  authority=${1#*://}
  authority=${authority%%[/?#]*}
  authority=$(printf '%s' "$authority" | tr '[:upper:]' '[:lower:]')
  case "$scheme:$authority" in
    https:*:443) authority=${authority%:443} ;;
    http:*:80) authority=${authority%:80} ;;
  esac
  printf '%s://%s' "$scheme" "$authority"
}

check_url() {
  matches "$2" "$url_pattern" ||
    fail "BAUKIT_WEB_$1 must be an absolute http(s) URL without quotes, spaces, ';' or ','"
  case $2 in
    http://*)
      [ "$allow_http" = true ] ||
        fail "BAUKIT_WEB_$1 must use https; set BAUKIT_WEB_ALLOW_HTTP=true to allow http"
      ;;
  esac
}

clerk_origin() {
  encoded=$(printf '%s' "${2#pk_*_}" | tr '_-' '/+')
  while [ $(($(printf '%s' "$encoded" | wc -c) % 4)) -ne 0 ]; do
    encoded="$encoded="
  done
  host=$(printf '%s' "$encoded" | base64 -d 2>/dev/null) ||
    fail "BAUKIT_WEB_$1 does not encode a Clerk frontend API host"
  host=${host%\$}
  matches "$host" "$host_pattern" ||
    fail "BAUKIT_WEB_$1 does not encode a Clerk frontend API host"
  printf 'https://%s' "$host"
}

# Spaces and backticks are escaped too, because they end or open an attribute without quotes.
html_value() {
  printf '%s' "$1" | sed "s/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g; s/'/\&#39;/g; s/ /\&#32;/g; s/\`/\&#96;/g"
}

json_value() {
  case $2 in
    url) check_url "$1" "$3" ;;
    bool)
      matches "$3" '^(true|false)$' || fail "BAUKIT_WEB_$1 must be true or false"
      printf '%s' "$3"
      return
      ;;
    scopes)
      matches "$3" '^[A-Za-z0-9._:/-]+( [A-Za-z0-9._:/-]+)*$' ||
        fail "BAUKIT_WEB_$1 must be scopes separated by single spaces"
      ;;
    clerk-key)
      matches "$3" '^pk_(live|test)_[A-Za-z0-9+/=_-]+$' ||
        fail "BAUKIT_WEB_$1 must be a Clerk publishable key (pk_live_... or pk_test_...)"
      ;;
    pattern:*)
      matches "$3" "^(${2#pattern:})\$" || fail "BAUKIT_WEB_$1 must match ${2#pattern:}"
      ;;
  esac
  printf '"%s"' "$3"
}

spec=$(cat "$spec_file") || fail "missing runtime value list $spec_file"
for extra in "$product_dir"/*.values; do
  [ -f "$extra" ] || continue
  spec="$spec$newline$(cat "$extra")"
done
[ -f "$template_file" ] || fail "missing CSP template $template_file"
[ -f "$html_file" ] || fail "missing page $html_file"

mkdir -p "$out_dir"
slots_file="$out_dir/slots"
: >"$slots_file"
html_slots_file="$out_dir/html-slots"
: >"$html_slots_file"
json=''
known=' '
while read -r name kind required key rest; do
  case $name in '' | '#'*) continue ;; esac
  matches "$name" '^[A-Z][A-Z0-9_]*$' || fail "runtime value name $name is not upper snake case"
  matches "$key" '^[A-Za-z][A-Za-z0-9]*$' || fail "runtime value $name has an invalid JSON key"
  [ -z "$rest" ] || fail "runtime value $name has extra columns"
  case $kind in url | bool | scopes | clerk-key | pattern:?*) ;; *) fail "runtime value $name has unknown kind $kind" ;; esac
  case $required in
    required | optional) ;;
    required-unless:?*)
      case $known in
        *" ${required#required-unless:} "*) ;;
        *) fail "runtime value $name must list ${required#required-unless:} on an earlier line" ;;
      esac
      ;;
    *) fail "runtime value $name must be required, optional or required-unless:<NAME>" ;;
  esac
  case $known in *" $name "*) fail "runtime value $name is listed twice" ;; esac
  known="$known$name "

  eval "value=\${BAUKIT_WEB_$name-}"
  if [ -z "$value" ]; then
    case $required in
      required) fail "BAUKIT_WEB_$name is required" ;;
      required-unless:*)
        eval "alternative=\${BAUKIT_WEB_${required#required-unless:}-}"
        [ -n "$alternative" ] ||
          fail "BAUKIT_WEB_$name is required unless BAUKIT_WEB_${required#required-unless:} is set"
        ;;
    esac
    printf '%s\n' "$name" >>"$slots_file"
    printf '%s\n' "$name" >>"$html_slots_file"
    continue
  fi
  case $value in
    *"$newline"*) fail "BAUKIT_WEB_$name contains a newline" ;;
  esac
  if printf '%s' "$value" | LC_ALL=C grep -q '[[:cntrl:]"\\]'; then
    fail "BAUKIT_WEB_$name contains a quote, backslash or control character"
  fi
  encoded=$(json_value "$name" "$kind" "$value")
  slot=''
  case $kind in
    url) slot=$(origin_of "$value") ;;
    clerk-key) slot=$(clerk_origin "$name" "$value") ;;
  esac
  printf '%s %s\n' "$name" "$slot" >>"$slots_file"
  printf '%s %s\n' "$name" "$(html_value "$value")" >>"$html_slots_file"
  json="$json${json:+,}\"$key\":$encoded"
done <<EOF
$spec
EOF

# The API trusts the local realm only in these environments. Unset counts as production.
case "$known:${BAUKIT_WEB_LOCAL_OIDC_ISSUER:+set}" in
  *" LOCAL_OIDC_ISSUER "*:set)
    case ${BAUKIT_WEB_ENVIRONMENT-} in
      local | testing) ;;
      *) fail "BAUKIT_WEB_LOCAL_OIDC_ISSUER needs BAUKIT_WEB_ENVIRONMENT to be local or testing" ;;
    esac
    ;;
esac

opener_policy='"same-origin"'
case "$known:${BAUKIT_WEB_POPUP_SIGN_IN-}" in
  *" POPUP_SIGN_IN "*:true) opener_policy="\$baukit_popup_opener_policy" ;;
esac

for variable in $(env | sed -n 's/^BAUKIT_WEB_\([A-Z0-9_]*\)=.*/\1/p'); do
  case "$known ALLOW_HTTP " in
    *" $variable "*) ;;
    *) printf 'baukit-web: ignoring BAUKIT_WEB_%s, which no runtime value declares\n' "$variable" >&2 ;;
  esac
done

policy=$(awk '
  FILENAME == ARGV[1] { known[$1] = 1; value[$1] = $2; next }
  NF == 0 { next }
  {
    line = $1
    count = 0
    split("", seen)
    for (i = 2; i <= NF; i++) {
      source = $i
      if (source ~ /^@[A-Z][A-Z0-9_]*@$/) {
        slot = substr(source, 2, length(source) - 2)
        if (!(slot in known)) {
          print "baukit-web: the CSP template uses " source ", which no runtime value declares" > "/dev/stderr"
          failed = 1
          exit 1
        }
        source = value[slot]
        if (source == "") continue
        if (source ~ /^http:/) insecure = 1
      }
      if (source in seen) continue
      seen[source] = 1
      line = line " " source
      count++
    }
    if (NF > 1 && count == 0) line = line " " sprintf("%c", 39) "none" sprintf("%c", 39)
    lines[++total] = line
  }
  END {
    if (failed) exit 1
    separator = ""
    for (i = 1; i <= total; i++) {
      if (insecure && lines[i] == "upgrade-insecure-requests") continue
      printf "%s%s", separator, lines[i]
      separator = "; "
    }
  }
' "$slots_file" "$template_file") || exit 1
rm -f "$slots_file"

[ -n "$policy" ] || fail "the CSP template $template_file is empty"
case $policy in
  *'"'* | *'$'* | *\\* | *'{'* | *'}'*) fail "the rendered CSP contains a character nginx would interpret" ;;
esac

# The CSP allows inline scripts by their hash, so <script> and <style> keep their text. A comment
# keeps its text too, because a tag named in it starts no script.
LC_ALL=C awk '
  function filled(text,    result, slot) {
    result = ""
    while (match(text, /@[A-Z][A-Z0-9_]*@/)) {
      slot = substr(text, RSTART + 1, RLENGTH - 2)
      if (!(slot in value)) {
        print "baukit-web: index.html uses @" slot "@, which no runtime value declares" > "/dev/stderr"
        failed = 1
        exit 1
      }
      result = result substr(text, 1, RSTART - 1) value[slot]
      text = substr(text, RSTART + RLENGTH)
    }
    return result text
  }
  FILENAME == ARGV[1] { value[$1] = substr($0, length($1) + 2); next }
  { page = page $0 "\n" }
  END {
    if (failed) exit 1
    while (match(tolower(page), /<!--|<(script|style)[ \t\r\n>]/)) {
      opening = substr(tolower(page), RSTART, RLENGTH)
      closing = opening == "<!--" ? "-->" : "</" substr(opening, 2, RLENGTH - 2)
      before = substr(page, 1, RSTART - 1)
      page = substr(page, RSTART)
      raw_end = index(tolower(page), closing)
      if (raw_end == 0) raw_end = length(page) + 1
      printf "%s%s", filled(before), substr(page, 1, raw_end - 1)
      page = substr(page, raw_end)
    }
    printf "%s", filled(page)
  }
' "$html_slots_file" "$html_file" >"$out_dir/index.html.tmp" || exit 1
rm -f "$html_slots_file"
mv "$out_dir/index.html.tmp" "$out_dir/index.html"

printf '%s%s%s\n' '{' "$json" '}' >"$out_dir/runtime-config.json.tmp"
mv "$out_dir/runtime-config.json.tmp" "$out_dir/runtime-config.json"
printf 'add_header Content-Security-Policy "%s" always;\n' "$policy" >"$out_dir/csp.conf.tmp"
mv "$out_dir/csp.conf.tmp" "$out_dir/csp.conf"
printf 'add_header Cross-Origin-Opener-Policy %s always;\n' "$opener_policy" >"$out_dir/opener-policy.conf.tmp"
mv "$out_dir/opener-policy.conf.tmp" "$out_dir/opener-policy.conf"
printf 'baukit-web: wrote %s/runtime-config.json, index.html and the security headers\n' "$out_dir"
