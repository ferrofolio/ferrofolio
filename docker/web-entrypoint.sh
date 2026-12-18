#!/bin/sh
# Tells the web UI where the backend is (the URL the *browser* uses).
set -eu
printf '{ "api_url": "%s" }\n' "${FERROFOLIO_API_URL}" > /public/config.json
exec static-web-server "$@"
