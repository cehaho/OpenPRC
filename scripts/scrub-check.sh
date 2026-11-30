#!/usr/bin/env bash
# Guard against leaking internal/confidential content into the public tree.
# Fails (exit 1) if any forbidden marker is found under crates/.
# Run locally and in CI on every push/PR.
set -uo pipefail
cd "$(dirname "$0")/.."

# Patterns that must NEVER appear in the public source.
# (Clause numbers like 8.4.10.2 and PRC format hex constants are expected and
#  are not matched here; we target real internal markers only.)
patterns=(
  'Emilien|Etadam|etadam\.com'       # author name / company / email must not appear
  'LicenseRef-Etadam-Proprietaire'   # proprietary header must be gone
  'Réf &[[:space:]]*client'          # client reference fixtures
  'Projest'                          # internal project-sync system
  'POCKET_ID|Pocket ID'              # internal SSO config
  'moteur-signature|MOTEUR_CLE'      # engine licence signing key
  'PROJEST_TOKEN|PROJEST_URL'        # internal API token/url
)

fail=0
for p in "${patterns[@]}"; do
  if hits=$(grep -rnE "$p" crates/ 2>/dev/null); then
    echo "SCRUB: forbidden marker matched /$p/:"
    echo "$hits" | sed 's/^/  /'
    fail=1
  fi
done

if [ "$fail" -ne 0 ]; then
  echo ""
  echo "scrub-check FAILED — internal/confidential content detected."
  exit 1
fi
echo "scrub-check OK — no internal markers found."
