#!/usr/bin/env bash
# Add SHA256SUMS.txt to a GitHub release (a draft too): the SHA-256 of every file on it.
# The release workflow runs this once both builds have uploaded their installers; it
# can be run by hand for an existing release as well. Needs `gh` (signed in, or GH_TOKEN
# set), `curl` and `sha256sum`.
#
#   scripts/release-checksums.sh "Archivist v0.2.0" [owner/repo]
#
# People check a download with `shasum -a 256 -c SHA256SUMS.txt --ignore-missing`
# (macOS, Linux) or by comparing `Get-FileHash <file>` (Windows).
set -euo pipefail

name="${1:?release name, e.g. \"Archivist v0.2.0\"}"
repo="${2:-${GITHUB_REPOSITORY:-bitnook-cc/archivist}}"
token="${GH_TOKEN:-$(gh auth token)}"
sums="SHA256SUMS.txt"

id=$(gh api --paginate "repos/$repo/releases?per_page=100" --jq ".[] | select(.name == \"$name\") | .id" | head -n 1)
if [ -z "$id" ]; then
  echo "No release named \"$name\" in $repo." >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# Every asset but an older SHA256SUMS.txt, by id (a draft's download URLs need the API).
gh api "repos/$repo/releases/$id/assets?per_page=100" --jq ".[] | select(.name != \"$sums\") | \"\(.id) \(.name)\"" |
  while read -r asset file; do
    gh api -H "Accept: application/octet-stream" "repos/$repo/releases/assets/$asset" > "$work/$file"
  done
if [ -z "$(ls -A "$work")" ]; then
  echo "\"$name\" has no files yet." >&2
  exit 1
fi
(cd "$work" && sha256sum -- * | sed 's/ \*/  /' > "$sums")
cat "$work/$sums"

# Replace the old list, if there is one.
old=$(gh api "repos/$repo/releases/$id/assets?per_page=100" --jq ".[] | select(.name == \"$sums\") | .id")
if [ -n "$old" ]; then
  gh api -X DELETE "repos/$repo/releases/assets/$old"
fi
curl --fail --silent --show-error -X POST \
  -H "Authorization: Bearer $token" \
  -H "Accept: application/vnd.github+json" \
  -H "Content-Type: text/plain" \
  --data-binary @"$work/$sums" \
  "https://uploads.github.com/repos/$repo/releases/$id/assets?name=$sums" > /dev/null
echo "Added $sums to \"$name\"."
