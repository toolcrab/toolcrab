#!/bin/bash
# Creates the "Toolcrab Dev" code-signing identity once, in your LOGIN keychain only.
#
# Why: macOS ties privacy permissions (audio capture, later Accessibility) to the app's
# signature. An ad-hoc signature changes with every build, so a permission would be asked for
# again after each rebuild. A self-signed certificate stays the same, so the grant survives.
#
# What it adds: one self-signed certificate (code signing only, valid 10 years) and its
# private key, plus a "trust for code signing" setting for that certificate in your user
# trust settings. Nothing goes to the System keychain; no sudo.
#
# macOS dialogs you will see:
#   1. "You are making changes to your Certificate Trust Settings" -> enter your login
#      password and click "Update Settings" (from `security add-trusted-cert`).
#   2. On the first signing, maybe "codesign wants to sign using key ..." -> type your login
#      password and click "Always Allow".
set -euo pipefail

name="Toolcrab Dev"
keychain="$HOME/Library/Keychains/login.keychain-db"

if security find-certificate -c "$name" "$keychain" > /dev/null 2>&1; then
    echo "The \"$name\" certificate already exists in your login keychain; nothing to do."
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cat > "$work/cert.cnf" <<'CONFIG'
[req]
distinguished_name = subject
prompt = no
[subject]
CN = Toolcrab Dev
[codesign]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CONFIG

openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
    -config "$work/cert.cnf" -extensions codesign \
    -keyout "$work/key.pem" -out "$work/cert.pem"

# The .p12 file only carries the key into the keychain; this password protects that temporary
# file and is thrown away with it.
transfer_password="toolcrab-temporary"
legacy=()
if openssl version | grep -q '^OpenSSL 3'; then
    # OpenSSL 3 encrypts .p12 files in a way `security import` cannot read.
    legacy=(-legacy)
fi
openssl pkcs12 -export "${legacy[@]+"${legacy[@]}"}" -name "$name" \
    -inkey "$work/key.pem" -in "$work/cert.pem" \
    -out "$work/identity.p12" -passout "pass:$transfer_password"

# -T: let /usr/bin/codesign use the key without asking each time.
security import "$work/identity.p12" -k "$keychain" -P "$transfer_password" -T /usr/bin/codesign

# Trust this certificate for code signing (user trust settings; shows a password dialog).
security add-trusted-cert -r trustRoot -p codeSign -k "$keychain" "$work/cert.pem"

echo
echo "Added to your login keychain:"
security find-certificate -c "$name" -Z "$keychain" | grep -E '^SHA-1 hash:'
echo "  certificate \"$name\" with its private key, trusted for code signing (your user only)."
echo
echo "To remove it later:"
echo "  security find-certificate -c \"$name\" -p > /tmp/toolcrab-dev.pem"
echo "  security remove-trusted-cert /tmp/toolcrab-dev.pem"
echo "  security delete-identity -c \"$name\" \"$keychain\""
echo "or in Keychain Access: login > My Certificates > \"$name\" > Delete (removes the key too)."
