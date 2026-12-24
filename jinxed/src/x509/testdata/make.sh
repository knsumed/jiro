#!/usr/bin/env bash
# Makes the certificates the x509 tests use (and the TLS tests serve), with
# fixed dates so the tests can pass `now` explicitly. Needs openssl 3.
# Run from anywhere: ./make.sh. Keys are test keys, made fresh each run.
#
#   root          RSA 2048, self-signed, 2025-2055 (notAfter is a GeneralizedTime)
#   inter         P-256 CA, signed by root (sha256WithRSAEncryption)
#   inter-twin    the same subject as inter, another key (signed by root)
#   leaf          P-256, by inter (ecdsa-with-SHA256): test.arcane, *.wild.arcane, 10.0.2.2
#   expired       by inter, 2020-2021, test.arcane
#   wrongname     by inter, other.arcane
#   notca         CA:FALSE "intermediate" by root; notca-leaf by it
#   pl0           CA with pathlen:0 by root; pl0-below (CA) by pl0; pl0-leaf by pl0-below
#   critical      by inter, with an unknown critical extension
#   pss           RSA 2048 leaf, by root with RSASSA-PSS (SHA-256, salt 32)
#   p384          P-384 leaf, by inter (ecdsa-with-SHA384)
#   loop-a, loop-b  A signed by B and B signed by A; loop-leaf by A
#   v1root        an RSA root with no extensions (version 1), 2025-2030; v1leaf by
#                 it (version 1); v1child by it (version 3, 2025-2045)
#   inter-old     inter's name and key, 2020-2021
#   email-ca      CA by root whose extendedKeyUsage is emailProtection only;
#                 email-ca-leaf by it (no EKU, test.arcane)
#   email-leaf    by inter, EKU emailProtection; client-leaf: clientAuth;
#                 any-leaf: anyExtendedKeyUsage (all test.arcane)
#   nc-ca         CA by root with a non-critical nameConstraints (permitted
#                 example.org); nc-leaf by it (test.arcane)
# `./make.sh more` makes only these last ones, with the keys already here.
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cat > "$tmp/ca.cnf" <<CNF
[ ca ]
default_ca = test
[ test ]
dir = $tmp
database = $tmp/index.txt
serial = $tmp/serial
new_certs_dir = $tmp
policy = any
unique_subject = no
copy_extensions = none
default_md = sha256
[ any ]
commonName = optional
organizationName = optional
[ v1 ]
[ root ]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
subjectKeyIdentifier = hash
[ intermediate ]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign, digitalSignature
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
[ pl0 ]
basicConstraints = critical, CA:TRUE, pathlen:0
keyUsage = critical, keyCertSign, cRLSign
[ notca ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, keyCertSign, digitalSignature
[ leaf ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
subjectAltName = DNS:test.arcane, DNS:*.wild.arcane, IP:10.0.2.2
[ testname ]
basicConstraints = critical, CA:FALSE
subjectAltName = DNS:test.arcane
[ othername ]
basicConstraints = critical, CA:FALSE
subjectAltName = DNS:other.arcane
[ critical ]
basicConstraints = critical, CA:FALSE
subjectAltName = DNS:test.arcane
1.3.6.1.4.1.55555.1 = critical, ASN1:UTF8String:unknown
[ email_ca ]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
extendedKeyUsage = emailProtection
[ email_leaf ]
basicConstraints = critical, CA:FALSE
extendedKeyUsage = emailProtection
subjectAltName = DNS:test.arcane
[ client_leaf ]
basicConstraints = critical, CA:FALSE
extendedKeyUsage = clientAuth
subjectAltName = DNS:test.arcane
[ any_leaf ]
basicConstraints = critical, CA:FALSE
extendedKeyUsage = anyExtendedKeyUsage
subjectAltName = DNS:test.arcane
[ nc_ca ]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
nameConstraints = permitted;DNS:example.org
CNF
touch "$tmp/index.txt"
echo 1000 > "$tmp/serial"

rsa() { openssl genpkey -quiet -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$1.key"; }
ec() { openssl genpkey -quiet -algorithm EC -pkeyopt ec_paramgen_curve:"$2" -pkeyopt ec_param_enc:named_curve -out "$1.key"; }

# sign NAME SUBJECT ISSUER(self|name) SECTION START END [openssl ca options...]
sign() {
  local name=$1 subj=$2 issuer=$3 sec=$4 start=$5 end=$6
  shift 6
  openssl req -new -key "$name.key" -subj "$subj" -out "$tmp/$name.csr"
  local who=(-cert "$issuer.pem" -keyfile "$issuer.key")
  if [ "$issuer" = self ]; then who=(-selfsign -keyfile "$name.key"); fi
  openssl ca -batch -notext -config "$tmp/ca.cnf" -preserveDN "${who[@]}" \
    -in "$tmp/$name.csr" -out "$name.pem" -extensions "$sec" \
    -startdate "$start" -enddate "$end" "$@" 2>/dev/null
  openssl x509 -in "$name.pem" -outform DER -out "$name.der"
}

Y25=20250101000000Z
Y45=20450101000000Z

more() {
  ec email-ca P-256;  sign email-ca "/O=arcane/CN=arcane mail only" root email_ca $Y25 $Y45
  ec email-ca-leaf P-256; sign email-ca-leaf "/CN=test.arcane" email-ca testname $Y25 $Y45
  ec email-leaf P-256; sign email-leaf "/CN=test.arcane" inter email_leaf $Y25 $Y45
  ec client-leaf P-256; sign client-leaf "/CN=test.arcane" inter client_leaf $Y25 $Y45
  ec any-leaf P-256;  sign any-leaf "/CN=test.arcane" inter any_leaf $Y25 $Y45
  ec nc-ca P-256;     sign nc-ca "/O=arcane/CN=arcane example.org only" root nc_ca $Y25 $Y45
  ec nc-leaf P-256;   sign nc-leaf "/CN=test.arcane" nc-ca testname $Y25 $Y45
}
if [ "${1:-}" = more ]; then
  openssl x509 -inform der -in inter.der -out inter.pem
  more
  for f in *.pem; do [ "$f" = root.pem ] || rm -f "$f"; done
  exit 0
fi

rsa root;        sign root "/O=arcane/CN=arcane test root" self root $Y25 20550101000000Z
ec inter P-256;  sign inter "/O=arcane/CN=arcane test intermediate" root intermediate $Y25 $Y45
ec inter-twin P-256; sign inter-twin "/O=arcane/CN=arcane test intermediate" root intermediate $Y25 $Y45
ec leaf P-256;   sign leaf "/CN=test.arcane" inter leaf $Y25 $Y45
ec expired P-256; sign expired "/CN=test.arcane" inter testname 20200101000000Z 20210101000000Z
ec wrongname P-256; sign wrongname "/CN=other.arcane" inter othername $Y25 $Y45
ec notca P-256;  sign notca "/O=arcane/CN=arcane not a ca" root notca $Y25 $Y45
ec notca-leaf P-256; sign notca-leaf "/CN=test.arcane" notca testname $Y25 $Y45
ec pl0 P-256;    sign pl0 "/O=arcane/CN=arcane pathlen 0" root pl0 $Y25 $Y45
ec pl0-below P-256; sign pl0-below "/O=arcane/CN=arcane below pathlen 0" pl0 intermediate $Y25 $Y45
ec pl0-leaf P-256; sign pl0-leaf "/CN=test.arcane" pl0-below testname $Y25 $Y45
ec critical P-256; sign critical "/CN=test.arcane" inter critical $Y25 $Y45
rsa pss;         sign pss "/CN=test.arcane" root testname $Y25 $Y45 \
                   -sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:digest -sigopt rsa_mgf1_md:sha256
ec p384 P-384;   sign p384 "/CN=test.arcane" inter testname $Y25 $Y45 -md sha384

# The loop: two CAs, each signed by the other. Self-signed stand-ins give
# `openssl ca` each issuer's name; the stand-ins are not kept.
ec loop-a P-256; ec loop-b P-256
cp loop-a.key "$tmp/sa.key"; cp loop-b.key "$tmp/sb.key"
(cd "$tmp" && sign sa "/O=arcane/CN=arcane loop a" self root $Y25 $Y45 && sign sb "/O=arcane/CN=arcane loop b" self root $Y25 $Y45)
cp "$tmp/sa.pem" "$tmp/sa.key" "$tmp/sb.pem" "$tmp/sb.key" .
sign loop-a "/O=arcane/CN=arcane loop a" sb intermediate $Y25 $Y45
sign loop-b "/O=arcane/CN=arcane loop b" sa intermediate $Y25 $Y45
rm -f sa.* sb.*
ec loop-leaf P-256; sign loop-leaf "/CN=test.arcane" loop-a testname $Y25 $Y45

rsa v1root;      sign v1root "/O=arcane/CN=arcane v1 root" self v1 $Y25 20300101000000Z
ec v1leaf P-256; sign v1leaf "/CN=test.arcane" v1root v1 $Y25 $Y45
ec v1child P-256; sign v1child "/CN=test.arcane" v1root testname $Y25 $Y45

# inter again (same name, same key), out of date.
cp inter.key inter-old.key
sign inter-old "/O=arcane/CN=arcane test intermediate" root intermediate 20200101000000Z 20210101000000Z

more

# Only root.pem stays as PEM (the PEM tests read it); the rest is DER.
for f in *.pem; do [ "$f" = root.pem ] || rm -f "$f"; done
ls *.der | wc -l
