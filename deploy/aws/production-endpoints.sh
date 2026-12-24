#!/usr/bin/env bash
set -euo pipefail
for variable in $(compgen -e); do
  case "$variable" in
    AWS_ENDPOINT_URL* | AWS_S3_ENDPOINT | AWS_STS_ENDPOINT | AWS_IAM_ENDPOINT | AWS_DYNAMODB_ENDPOINT) echo "refused: $variable is set; the production scripts take no AWS endpoint from the environment, unset it" >&2; exit 2 ;;
  esac
done
for shared in "${AWS_CONFIG_FILE:-$HOME/.aws/config}" "${AWS_SHARED_CREDENTIALS_FILE:-$HOME/.aws/credentials}"; do
  if [ -e "$shared" ] && grep -Eq '^[[:space:]]*\[services[[:space:]]|endpoint_url' "$shared"; then echo "refused: $shared holds an endpoint_url or a services section; a configured endpoint could redirect the AWS calls; point AWS_CONFIG_FILE at a production-only config file" >&2; exit 2; fi
done
