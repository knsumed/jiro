#!/bin/sh
# Makes the signature fixtures for the crypto tests with OpenSSL 3.
# Run it from this directory. Keys are new each run; the private keys are
# thrown away, only public keys and signatures are kept.
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

printf 'arcane checks this message.\n' > msg.txt

# RSA: modulus as raw big-endian bytes (the exponent is 65537), then
# PKCS#1 v1.5 and PSS signatures with each hash.
for bits in 1024 2048 2057 4096; do
    # 2057 bits needs three primes: OpenSSL makes even sizes from two.
    primes=2; [ $bits = 2057 ] && primes=3
    openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:$bits \
        -pkeyopt rsa_keygen_primes:$primes -out "$tmp/rsa$bits.pem" 2>/dev/null
    openssl rsa -in "$tmp/rsa$bits.pem" -noout -modulus | sed 's/^Modulus=//' | perl -ne 'chomp; $_ = "0$_" if length($_) % 2; print pack("H*", $_)' > rsa$bits.n
done
for bits in 2048 4096; do
    for h in sha256 sha384 sha512; do
        openssl dgst -$h -sign "$tmp/rsa$bits.pem" -out rsa$bits-pkcs1-$h.sig msg.txt
        openssl dgst -$h -sign "$tmp/rsa$bits.pem" -sigopt rsa_padding_mode:pss \
            -sigopt rsa_pss_saltlen:digest -out rsa$bits-pss-$h.sig msg.txt
    done
done
# 2057 bits: the PSS encoding is one byte shorter than the modulus.
openssl dgst -sha256 -sign "$tmp/rsa2057.pem" -out rsa2057-pkcs1-sha256.sig msg.txt
openssl dgst -sha256 -sign "$tmp/rsa2057.pem" -sigopt rsa_padding_mode:pss \
    -sigopt rsa_pss_saltlen:digest -out rsa2057-pss-sha256.sig msg.txt
# A 1024-bit key: too small, must not verify.
openssl dgst -sha256 -sign "$tmp/rsa1024.pem" -out rsa1024-pkcs1-sha256.sig msg.txt
openssl dgst -sha256 -sign "$tmp/rsa1024.pem" -sigopt rsa_padding_mode:pss \
    -sigopt rsa_pss_saltlen:digest -out rsa1024-pss-sha256.sig msg.txt

# ECDSA: the public point (04 || X || Y, the end of the DER public key)
# and DER signatures.
openssl ecparam -name prime256v1 -genkey -noout -out "$tmp/p256.pem"
openssl ecparam -name secp384r1 -genkey -noout -out "$tmp/p384.pem"
openssl ec -in "$tmp/p256.pem" -pubout -outform DER 2>/dev/null | tail -c 65 > p256.point
openssl ec -in "$tmp/p384.pem" -pubout -outform DER 2>/dev/null | tail -c 97 > p384.point
openssl dgst -sha256 -sign "$tmp/p256.pem" -out p256-sha256.sig msg.txt
openssl dgst -sha384 -sign "$tmp/p256.pem" -out p256-sha384.sig msg.txt
openssl dgst -sha384 -sign "$tmp/p384.pem" -out p384-sha384.sig msg.txt
openssl dgst -sha512 -sign "$tmp/p384.pem" -out p384-sha512.sig msg.txt

# Check that OpenSSL itself accepts what it made.
openssl ec -in "$tmp/p256.pem" -pubout -out "$tmp/p256.pub" 2>/dev/null
openssl ec -in "$tmp/p384.pem" -pubout -out "$tmp/p384.pub" 2>/dev/null
openssl dgst -sha256 -verify "$tmp/p256.pub" -signature p256-sha256.sig msg.txt
openssl dgst -sha384 -verify "$tmp/p256.pub" -signature p256-sha384.sig msg.txt
openssl dgst -sha384 -verify "$tmp/p384.pub" -signature p384-sha384.sig msg.txt
openssl dgst -sha512 -verify "$tmp/p384.pub" -signature p384-sha512.sig msg.txt
