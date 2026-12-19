#!/bin/sh
# Decide whether this commit should be released.
#
# Reads the version from Cargo.toml and compares it with the repository's
# version tags. Prints key=value lines for $GITHUB_OUTPUT:
#   version=0.3.0  tag=v0.3.0  release=true|false  prerelease=true|false
# and, when a release is due, writes that version's CHANGELOG section to
# the file named by $NOTES_FILE (default: release-notes.md).
#
# Usage: release-plan.sh "<existing tags, one per line>"
set -eu

tags=${1:-}
notes_file=${NOTES_FILE:-release-notes.md}

# The first `version = "..."` inside [package].
version=$(awk '
  /^\[/ { in_pkg = ($0 == "[package]") }
  in_pkg && /^version[[:space:]]*=/ {
    sub(/^version[[:space:]]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit
  }' Cargo.toml)

if [ -z "$version" ]; then
  echo "No version found in Cargo.toml" >&2
  exit 1
fi

tag="v$version"
release=true
reason=""

if printf '%s\n' "$tags" | grep -qx "$tag"; then
  release=false
  reason="$tag already exists"
else
  # Only release when the version goes up past the latest full release,
  # never for an older number. A pre-release like 0.3.0-rc.1 counts as 0.3.0.
  highest=$(printf '%s\n' "$tags" | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sed 's/^v//' | sort -V | tail -n 1 || true)
  base=${version%%-*}
  if [ -n "$highest" ] && { [ "$base" = "$highest" ] || [ "$(printf '%s\n%s\n' "$highest" "$base" | sort -V | tail -n 1)" != "$base" ]; }; then
    release=false
    reason="$version is not higher than the latest release v$highest"
  fi
fi

case "$version" in
  *-*) prerelease=true ;;
  *) prerelease=false ;;
esac

if [ "$release" = true ]; then
  # The "## <version>" section of CHANGELOG.md, up to the next "## ".
  if [ -f CHANGELOG.md ]; then
    awk -v v="$version" '
      /^## / { if (found) exit; h = $0; sub(/^## +/, "", h); sub(/[[:space:]].*$/, "", h); gsub(/[][]/, "", h); sub(/^v/, "", h); if (h == v) { found = 1; next } }
      found { print }' CHANGELOG.md | sed -e '/./,$!d' > "$notes_file"
  else
    : > "$notes_file"
  fi
  echo "Releasing $tag" >&2
else
  echo "Not releasing: $reason" >&2
fi

echo "version=$version"
echo "tag=$tag"
echo "release=$release"
echo "prerelease=$prerelease"
