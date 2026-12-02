#!/bin/sh
set -eu

# Writes env-config.js, which the web app loads before its bundle (see frontend/app/src/env.js).
# Only the variables listed here reach the browser: every value in this file is public, so server
# settings and secrets that share the FERROFOLIO_ prefix must never be copied into it.
NGINX_ROOT_DIR="/usr/share/nginx/html"
OUTPUT_FILE="$NGINX_ROOT_DIR/env-config.js"
PUBLIC_VARIABLES="BASE_URL BS_FRONTEND_DSN BS_ENVIRONMENT TICKER_ICON_URL"

mkdir -p "$NGINX_ROOT_DIR"

{
    echo "window.runtimeVariables = {"
    for js_name in $PUBLIC_VARIABLES; do
        eval "is_set=\${FERROFOLIO_$js_name+x}"
        if [ -n "$is_set" ]; then
            eval "value=\$FERROFOLIO_$js_name"
            # Backslashes first, then single quotes; line breaks would end the string literal.
            escaped_value=$(printf '%s' "$value" | tr -d '\r\n' | sed -e 's/\\/\\\\/g' -e "s/'/\\\\'/g")
            printf "  %s: '%s',\n" "$js_name" "$escaped_value"
        fi
    done
    echo "};"
} > "$OUTPUT_FILE"

echo "Runtime environment configuration generated at $OUTPUT_FILE:"
cat "$OUTPUT_FILE"
