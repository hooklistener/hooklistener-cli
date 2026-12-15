#!/usr/bin/env bash
set -euo pipefail

# Usage: publish-npm.sh <version> <package-tarball> <expected-integrity>
# Example: publish-npm.sh 1.8.0 /tmp/hooklistener-1.8.0.tgz sha512-...
#
# Run from the repository root in the release workflow's publish-npm job.

VERSION="${1:?Missing exact version}"
PACKAGE_TARBALL="${2:?Missing exact package tarball}"
EXPECTED_INTEGRITY="${3:?Missing expected package integrity}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PKG_DIR="${ROOT}/npm/packages/hooklistener"

if [[ ! "${VERSION}" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo "::error::npm publication requires an exact stable semantic version."
  exit 1
fi

if ! jq -e \
  --arg version "${VERSION}" \
  '.name == "hooklistener" and .version == $version' \
  "${PKG_DIR}/package.json" >/dev/null; then
  echo "::error::Committed npm package identity does not match ${VERSION}."
  exit 1
fi

if [[ ! -f "${PACKAGE_TARBALL}" ]] || [[ -L "${PACKAGE_TARBALL}" ]]; then
  echo "::error::The exact npm package tarball is missing or unsafe."
  exit 1
fi

if [[ ! "${EXPECTED_INTEGRITY}" =~ ^sha512-[A-Za-z0-9+/]+={0,2}$ ]]; then
  echo "::error::The expected npm package integrity is malformed."
  exit 1
fi

actual_integrity="$(
  PACKAGE_TARBALL="${PACKAGE_TARBALL}" node <<'NODE'
const crypto = require("node:crypto");
const fs = require("node:fs");

const contents = fs.readFileSync(process.env.PACKAGE_TARBALL);
const digest = crypto.createHash("sha512").update(contents).digest("base64");
process.stdout.write(`sha512-${digest}`);
NODE
)"
if [[ "${actual_integrity}" != "${EXPECTED_INTEGRITY}" ]]; then
  echo "::error::The npm package tarball changed after its registry-state check."
  exit 1
fi

if [[ "${GITHUB_ACTIONS:-}" != "true" || -z "${ACTIONS_ID_TOKEN_REQUEST_URL:-}" ||
      -z "${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-}" ]]; then
  echo "::error::npm trusted publishing requires GitHub Actions with id-token: write."
  exit 1
fi

# npm can fall back to configured credentials if the OIDC exchange fails.
if [[ -n "${NPM_TOKEN:-}" || -n "${NODE_AUTH_TOKEN:-}" || -n "${NPM_ID_TOKEN:-}" ]]; then
  echo "::error::Remove explicit npm tokens from the trusted publishing job."
  exit 1
fi
export NPM_CONFIG_USERCONFIG=/dev/null

echo "Publishing hooklistener@${VERSION}..."
npm publish "${PACKAGE_TARBALL}" --access public --ignore-scripts \
  --registry=https://registry.npmjs.org --provenance

echo "npm package published successfully!"
