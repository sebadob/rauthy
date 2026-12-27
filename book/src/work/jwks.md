# JSON Web Keys

JSON Web Keys (JWKs) are used to sign JWT tokens. Multiple JWKs form a JSON Web Key Set (JWKS). These are private
/ public key pairs Rauthy generates internally in a cryptographically secure way. All of them are generated at
once, one for each algorithm Rauthy supports signing tokens with, which are

- RS256
- RS384
- RS512
- EdDSA
- ML-DSA-44
- ML-DSA-65

The **RSA** algorithms exist for compatibility. The `RS256` is the only mandatory algorithm by the OIDC RFC and
the `RS384`and `RS512` basically come for free, when you implement `RS256`. However, these algorithms, produce
pretty big signatures and are very slow to generate.

Rauthy does not support for **ECDSA** keys, because they are the worst option in this scenario in my opinion.
`ECDSA` keys have the advantage that they produce way smaller signatures than `RSA` keys and can be generated pretty
fast, but are slow at token validations. Tokens need to be validated with each single request, so you want to this
to be as fast as possible (without sacrificing security of course).

The best option is **EdDSA**, which uses `ed25519` keys. It is the fastest option at signing and validation, fast to
generate and produces the smallest signatures and therefore total token size. These are the default when you create
a new client, but some applications do not support them. If you have trouble logging in because of a problem with the
signature, try to change it to `RS256`.

## ML-DSA (FIPS 204)

`ML-DSA` is the post-quantum signature algorithm from **FIPS 204**, and Rauthy serializes its keys exactly like
**RFC 9964**: on `GET /oidc/certs` they are published with the `kty` **`AKP`** and their public key in the `pub`
member. `ML-DSA-44` and `ML-DSA-65` can be picked as a client's signing algorithm, `ML-DSA-87` is accepted for
validation only and is never generated or signed with.

Key generation is disabled by default and is switched on with:

```toml
[access]
# Generates `ML-DSA-44` and `ML-DSA-65` keys at bootstrap and on rotation, and makes
# them selectable as a client's token signing algorithm.
#
# default: false
# overwritten by: PQC_SIGNATURES_ENABLED
pqc_signatures_enabled = false
```

Flipping it to `true` on a running deployment is the supported way in: the next key rotation, which the
`JWKs` page of the Admin UI triggers immediately, adds the `ML-DSA-44` and `ML-DSA-65` keys and makes
them selectable. With it `false` no `ML-DSA` row is ever written, which is what makes an upgrade from
an older release change nothing.

Releases up to `v0.38.0` cannot read an `ML-DSA` row in the `jwks` table and answer `/oidc/certs` with a `500`.
Rauthy normally guarantees a downgrade to any earlier release, and enabling the switch is the one case that
breaks it: in `[[cluster]]` mode the switch is flipped only when every node of the cluster runs a newer release
than `v0.38.0`, never during a rolling upgrade. Once the keys exist, disabling the switch does not undo that,
because the cleanup keeps the newest key of every algorithm and at least one `ML-DSA` row stays in the table; a
downgrade to `v0.38.0` or older needs those rows deleted in the DB. A deployment that never enables the switch
can always downgrade.

A client that was set to `ML-DSA` while the switch was on keeps signing with the key set that is already in the
table when the switch is off again, because the newest key of every algorithm is never cleaned up. Rauthy stops
rotating that set, rejects the algorithm for every other client, and names each of these clients in its startup
log.

These signatures are big: `ML-DSA-65` signs 3.309 bytes, which is ~4.4k characters base64url, so a Bearer token
signed with it is ~4.9k characters on its own. This is what the default `access.token_len_limit` of 8192 accounts
for, also for an ML-DSA-87 token from another issuer, and `ML-DSA-44` (2.420 bytes) is the better choice for an
`id_token_alg`, which travels through the browser.
The public key of an `AKP` key is 1.312 / 1.952 bytes, which makes the whole `/oidc/certs` response multiple
kilobytes bigger than an `Ed25519` only set. Because of that, the endpoint sends an `ETag` with
`Cache-Control: public, max-age=0, must-revalidate` and answers a matching `If-None-Match` with an
empty `304`. Its body is cached pre-compressed for `Accept-Encoding: gzip` and `br`, built once with
the static compression level at the first request after a startup, a rotation, or a cache invalidation,
and served from the cache as it is. Every response names what it was served with in `Content-Encoding`
and varies on `Vary: Accept-Encoding`, which is the request header a shared cache has to key these
variants on. A client which asks for `identity`, or names no `Accept-Encoding` at all,
gets the JSON as it is, and the best compression a client accepts wins, because these bodies are
rebuilt once per rotation. Every request shape is cached on its own: each combination of `skip_okp`,
`skip_akp` and `rfc_9864` has its own pre-compressed entry, and the key of every entry carries the
Rauthy release, so a rolling upgrade never reads a set another release serialized. All of them are
invalidated with a key rotation, and with the cleanup of expired keys.

While `access.pqc_signatures_enabled` is on, `ML-DSA-44` and `ML-DSA-65` are also advertised in the `.well-known` document
for `id_token_signing_alg_values_supported`, `token_endpoint_auth_signing_alg_values_supported` and
`dpop_signing_alg_values_supported`.

Signing and validation are fast, a `ML-DSA-65` signature is created in ~0.3 ms and validated in ~0.06 ms, which is
faster than `RS256`.

Clients with strict JWKS parsers, which fail on a key type they do not know, can skip the `AKP` keys per request,
the same way `skip_okp=true` skips `OKP`:

```text
GET /oidc/certs?skip_akp=true
```

`skip_akp` defaults to the inverse of `access.pqc_signatures_enabled`: a deployment that does not generate
post-quantum keys does not serve them either, and one that does publishes its `AKP` keys until a client asks
for the reduced set. All three switches shape the collection response only, a single key is always served by
`GET /oidc/certs/{kid}`.

The `rauthy-client` library validates `AKP` keys only with its opt-in `ml-dsa` feature.

## Key Rotation

As long as your private key's do not leak, you technically do not need to rotate keys and generate new ones.
However, it is good practice to do this regularly. Usually, you don't need to care about this. Rauthy rotates its JWKS
**automatically** with default settings. This will happen on each 1. of the month at 03:30 in the morning.  
You can change this behavior with the following setting:

```toml
[lifetimes]
# JWKS auto rotate cronjob. This will (by default) rotate all JWKs every
# 1. day of the month. If you need smaller intervals, you may adjust this
# value. For security reasons, you cannot fully disable it.
# In a HA deployment, this job will only be executed on the current cache
# leader at that time.
# Format: "sec min hour day_of_month month day_of_week year"
# Seconds and year are optional. Day-of-week numbers follow standard
# cron: 0 and 7 are Sunday, 1 is Monday. Names like `Mon-Fri` work too.
#
# default: "0 30 3 1 * * *"
# overwritten by: JWK_AUTOROTATE_CRON
jwk_autorotate_cron = '0 30 3 1 * * *'
```

If you however had a secret's leak or something like this, you can of course rotate **manually**. You just need to log
in to the Admin UI:  
`Config` -> `JWKS` -> `Rotate Keys`

> [!NOTE]
> When Rauthy does a key rotation, the old keys will not be deleted immediately, because they will
> be needed for some
> additional time to verify existing tokens. 
>
> A rotation generates new keys which will then be used for any upcoming token signatures. The old
> keys will be 
> auto-deleted after 30 days, you don't need to care about cleanup.

## Rotation Event

Rauthy creates a new event when keys are rotated. The default level is `notice`. If you want to change this,
you can do so with:

```toml
[events]
# The level for the generated Event after the JWKS has
# been rotated
#
# default: notice
# overwritten by: EVENT_LEVEL_JWKS_ROTATE
level_jwks_rotate = 'notice'
```