# Reference Config

This shows a full example config with (hopefully) every value nicely described.

You can configure a lot here, but the most important variables you most-likely want to change when
going into production are the following. Lines beginning with `!!!` are absolutely mandatory. The
order matches their location in the reference config below.

- `user_registration.enable`, `user_registration.domain_restriction`
- `access.peer_ip_header_name` - when behind a CDN
- the whole `[cluster]` + `[database]` + `[email.*]` sections
- `bootstrap.admin_email`
- !!! `[encryption]`
- `hashing.max_hash_threads` in combination with `server.http_workers`
- !!! `server.pub_url` + `server.proxy_mode` + `server.trusted_proxies`
- `[tls]` if you don't terminate TLS on your reverse proxy
- !!! `webauthn.rp_id` + `webauthn.rp_origin` + `webauthn.rp_name`

> [!WARNING]
> When you go into production, make sure that you provide the included secrets / sensitive
> information in this file in an appropriate way. With docker, you can leave them inside this file
> (with proper access rights!), but when deploying with Kubernetes, either extract these values into
> Kubernetes secrets, or simply provide the whole config as one secret (my preferred approach).

````toml
# If set at the root level, this overwrites the location of the
# secrets file given via CLI args (`--secrets-file`).
#
# Any secret value set to `'$SECRETS'` triggers a lookup in this
# secrets file instead, e.g. `smtp_password = '$SECRETS'`.
#
# default: not set
# overwritten by: SECRETS_FILE
#secrets_file = 'secrets.toml'

[access]
# If set to true, the `/userinfo` endpoint will do additional
# validations. The non-strict mode will fetch the user by id from
# the `sub` claim and make sure it still exists and is enabled. The
# strict validation will do additional database fetches and
# validates every possible value. Additionally, it will look up a
# possibly linked user device from the `did` claim and make sure it
# still exists. It will also extract the `client_id` the token has
# been originally issued for from the `azp` claim, fetch it and
# make sure it still exists and is enabled.
#
# If you need CORS headers on the /userinfo endpoint, you must
# enable strict mode, because otherwise the additional data would
# be missing.
#
# If you don't need the extra validations, you can set this to
# `false` to save some resources, if your clients to a lot of
# `/userinfo` lookups.
#
# default: true
# overwritten by: USERINFO_STRICT
#userinfo_strict = true

# Can be set to `true` to disable authorization on `/oidc/introspect.
# This should usually never be done, but since the auth on that
# endpoint is not really standardized, you may run into issues with
# your client app. If so, please open an issue about it.
#
# default: false
# overwritten by: DANGER_DISABLE_INTROSPECT_AUTH
#danger_disable_introspect_auth = false

# If set to `true`, loopback redirect URIs (to `localhost`, `127.0.0.1`
# or `[::1]`) will match on any port, as required by RFC 8252 section 7.3
# for native / CLI apps that bind an ephemeral loopback port at runtime.
# Without a port, any will be valid, with a port, only the configured one
# is accepted.
#
# default: false
# overwritten by: RFC_8252_ENABLE
#rfc_8252_enable = false

# By default, `refresh_token`s will have an `nbf` claim, making them
# valid at the earlier of both `access_token.exp -
# lifetimes.refresh_nbf_skew_duration` and `iat +
# lifetimes.refresh_nbf_skew_percent` of the `access_token`'s lifetime.
# Any usage before this time will result in invalidation of the token
# itself, the `access_token` issued with it, and the session it belongs
# to, and nothing else, to prevent damage in case a client leaked the
# token by accident.
# The duration covers clients that refresh a fixed time before expiry,
# the percentage clients that refresh at a fraction of the window. Both
# defaults are wide enough for the common ones: the JS clients that
# refresh 120 s early, and the Angular OAuth client that refreshes at
# 75 % of the window.
# However, there are bad / lazy client implementations that do not
# respect either `nbf` in the `refresh_token`, or the `exp` claim in
# `access_token` and will refresh early while the current
# access_token is still valid. This does not only waste resources
# and time, but also makes it possible to have multiple valid
# `access_token`s at the same time for the same session. You should
# only disable the `nbf` claim if you have a good reason to do so.
# If disabled, the `nbf` claim will still exist, but always set to
# *now*.
#
# default: false
# overwritten by: DISABLE_REFRESH_TOKEN_NBF
#disable_refresh_token_nbf = false

# If set to true, a violation inside the CSRF protection middleware
# based on Sec-* headers will block invalid requests. Usually you
# always want this enabled. You may only set it to false during the
# first testing phase if you experience any issues with an already
# existing Rauthy deployment. In future releases, it will not be
# possible to disable these blocks.
#
# default: true
# overwritten by: SEC_HEADER_BLOCK
#sec_header_block = true

# If set to 'true', this will validate the remote peer IP address with
# each request and compare it with the IP which was used during the
# initial session creation / login. If the IP is different, the session
# will be rejected.
#
# This is a security hardening and prevents stolen access credentials,
# for instance if an attacker might have copied the encrypted session
# cookie and the XSRF token from the local storage from a user.
# However, this event is really unlikely, since it may only happen if
# an attacker has direct access to the machine itself.
#
# If your users are using mobile networks and get new IP addresses all
# the time, this means they have to do a new login each time. This is
# no big deal at all with Webauthn / FIDO keys anyway and should not
# be a reason to deactivate this feature.
#
# CAUTION: If you are running behind a reverse proxy which does not
# provide the X-FORWARDED-FOR header correctly, or you have the
# `proxy_mode` in this config disabled, this feature will not work.
# You can validate the IPs for each session in the Admin UI. If these
# are correct, your setup is okay.
#
# default: true
# overwritten by: SESSION_VALIDATE_IP
#session_validate_ip = true

# By default, Rauthy will log a warning into the logs, if an active
# password reset form is being accessed multiple times from different
# hosts. You can set this to `true` to actually block any following
# request after the initial one. This hardens the security of the
# password reset form a bit more, but will create problems with
# E-Mail providers like Microsoft, which cans the customers E-Mails
# and even uses links inside, which make them unusable with this set
# to `true`.
#
# This feature works by setting an encrypted cookie to the host
# whichever opens the password reset form for the very first time.
# All subsequent requests either need to provide that cookie or would
# otherwise be rejected.
#
# default: false
# overwritten by: PASSWORD_RESET_COOKIE_BINDING
#password_reset_cookie_binding = false

# Can be set to extract the remote client peer IP from a custom
# header name instead of the default mechanisms. This is needed
# when you are running behind a proxy which does not set the
# `X-REAL-IP` or `X-FORWARDED-FOR` headers correctly, or for
# instance when you proxy your requests through a CDN like
# Cloudflare, which adds custom headers in this case. For instance,
# if your requests are proxied through cloudflare, your would set
# `CF-Connecting-IP`.
# Needs a single IP address as its value and is only used with
# `proxy_mode = true`.
#
# overwritten by: PEER_IP_HEADER_NAME
#peer_ip_header_name = ''

# You can set different security levels for Rauthy's cookies. The
# safest option would be 'host', but may not be desirable when you
# host an application on the same origin behind a reverse proxy.
# In this case you might want to restrict to 'secure', which will
# then take the `cookie_set_path` from below into account. The last
# option is 'danger-insecure' which really should never be used
# unless you are just testing on localhost.
#
# default: host
# overwritten by: COOKIE_MODE
#cookie_mode = 'host'

# If set to 'true', Rauthy will bind the cookie to the `/auth`
# path. You may want to change this only for very specific reasons
# and if you are in such a situation, where you need this, you will
# know it. Otherwise, don't change this value.
#
# default: true
# overwritten by: COOKIE_SET_PATH
#cookie_set_path = true

# The `sub` claim should only contain End-User IDs. Therefore, it will
# be `null` for the `client_credentials` flow. However, some applications
# need the `sub` claim to contain the `client_id` in such a case for
# whatever reason (it exists in `azp` / `aud` already anyway). You can
# enable this setting here.
#
# CAUTION:
# Theoretically, it is possible to create a client with an Id that
# matches a user ID (if one with no uppercase chars was generated).
# If this is the case, it is NOT possible to distinguish between
# a user and a client token in such a scenario!
# The chance that an ID for a user without an uppercase char exists
# is almost 0, but it exists.
#
# default: false
# overwritten by: CLIENT_CREDENTIALS_MAP_SUB
#client_credentials_map_sub = false

# Sets the limit in characters for the maximum JWT token length that
# will be accepted when validating it. A typical `id_token` with quite
# a few additional custom attributes and scopes, signed with RS512,
# will usually be below 2000 characters, so the default is high
# enough that you should never worry about this value.
#
# Only if you create very big tokens and you get errors on the
# `/userinfo` for instance, you might want to increase this value.
# Otherwise, don't worry about it.
#
# The default covers ML-DSA signing: a Bearer token signed with
# ML-DSA-65 is ~4900 characters, because its signature alone is 4412,
# and an ML-DSA-87 token from another issuer is ~6600. A reverse proxy
# must keep up too: nginx `large_client_header_buffers` defaults to 8k,
# and the `Authorization` header of such a token is close to that.
#
# default: 8192
# overwritten by: TOKEN_LEN_LIMIT
#token_len_limit = 8192

# Generates ML-DSA (FIPS 204) signing keys during bootstrap and key
# rotation, and publishes them on the `/oidc/certs` endpoint as `AKP`
# keys with the `ML-DSA-44` and `ML-DSA-65` algorithms.
#
# The default is `false`, because strict JWKS parsers of existing
# clients may reject the new `kty`, and the tokens are considerably
# bigger. This will become `true` with a future major release.
#
# With `false` no `ML-DSA` key is ever written, which is what makes an
# upgrade from an older release change nothing. A running deployment
# enables it by setting this to `true` and rotating its keys, which the
# `JWKs` page of the Admin UI does immediately.
#
# Rauthy usually guarantees a downgrade to any earlier release, and
# this is the one case that breaks it: releases up to `v0.38.0` cannot
# read an `ML-DSA` row in the `jwks` table and answer `/oidc/certs`
# with a `500`. With `[[cluster]]` that means: enable it only when
# every node runs a newer release than `v0.38.0`, never during a
# rolling upgrade. And once the keys exist, a downgrade is not
# possible by disabling this again: the key cleanup always keeps the
# newest key of every algorithm, so at least one `ML-DSA` row stays in
# the table, and an older release needs those rows deleted in the DB.
#
# Clients that were set to `ML-DSA` while it was on keep signing with
# the key set in the `jwks` table after it is disabled again. Rauthy
# stops rotating that set and names every such client in its startup
# log.
#
# Clients that cannot handle `AKP` keys can skip them per request with
# `GET /oidc/certs?skip_akp=true`.
#
# default: false
# overwritten by: PQC_SIGNATURES_ENABLED
#pqc_signatures_enabled = false

# Revoke JWT access + refresh tokens if a user does a dedicated logout
# from the account dashboard via the logout button, or when a
# (backchannel) logout is being triggered from a client.
# In most situations, you want your tokens to be able to live longer
# than a session on Rauthy, especially refresh tokens, or access tokens
# issues to headless devices via the `device_code` flow.
#
# !!! CAUTION !!!
# JWT token revocation is a myth and doesn't exist. You can only
# blacklist, but not revoke them, even though that's the official term
# used in the RFC. Token revocation does only work, when a client
# validates tokens against the `/introspection` or `/userinfo`
# endpoints, but they will still be valid, if a client just validates
# via public keys!
#
# The default value of `false` makes the most sense, because token
# revocation is NOT reliable on its own! It only works with the
# "correct" implementation on the client side, which also involves
# a lot more resource and traffic usage!
#
# If a session is being force-deleted or a user is force-logged-out
# via the AdminUI, tokens will always be revoked, which makes the
# most sense.
#
# default: false
# overwritten by: TOKEN_REVOKE_ON_LOGOUT
#token_revoke_on_logout = false

# If set to true, tokens issued via the `device_code` flow will be
# revoked during `/logout`.
# These tokens are usually used on headless IoT devices or for CLIs
# on remote servers, and logging these back in can be a lot more
# work than the default logins via browser.
#
# This value will only be respected, if `token_revoke_on_logout` is
# set to `true` as well. Otherwise, tokens will only be revoked
# via the dedicated `revocation_endpoint` or forced logout from an
# admin.
#
# default: false
# overwritten by: TOKEN_REVOKE_DEVICE_TOKENS
#token_revoke_device_tokens = false

# If set to `true`, the `/auth/v1/whoami` endpoint will return all
# request headers. Only the `Cookie` and Rauthys internal CSRF headers
# will be hidden. Since this has the potential to leak sensitive
# information, depending on your networking, this is disabled by default.
#
# default: false
# overwritten by: WHOAMI_HEADERS
#whoami_headers = false

# You can hide the 'Admin' button on the root / landing page for the UI.
# The admin interface is always reachable via `/auth/v1/admin`, and the
# button will only redirect, of course, only when the user is assigned to
# the `rauthy_admin` role. However, if you are hosting some public service,
# you might not want the button to show up there.
#
# default: false
# overwritten by: ADMIN_BUTTON_HIDE
#admin_button_hide = false

# By default, the 'Password forgotten?' link on the login page will
# only show up after a failed login. If set to `true`, it will be
# visible from the start, even before the password input is shown.
#
# default: false
# overwritten by: PASSWORD_RESET_LINK_ALWAYS
#password_reset_link_always = false

# If set to `true`, requests to `/auth/v1/` will be redirected to
# `/auth/v1/account` (the account dashboard). This is useful if you want
# users to land directly on their account page when visiting the root URL.
#
# default: false
# overwritten by: REDIRECT_ROOT_TO_ACCOUNT
#redirect_root_to_account = false

[access.admin]
# CIDR ranges allowed to access the Admin API. If empty, no IP restriction is applied.
# If non-empty, both admin sessions and API keys must use an allowed peer IP.
#
# default: []
# overwritten by: ADMIN_CIDR_ALLOWLIST - single String, \n separated values
#cidr_allowlist = []

# Alpha-2 country codes allowed to access the Admin API. If empty, no country
# restriction is applied. Codes are normalized to uppercase.
#
# default: []
# overwritten by: ADMIN_COUNTRY_ALLOWLIST - single String, \n separated values
#country_allowlist = []

# If true, admin and API-key access is denied for unknown geolocation when
# country_allowlist is non-empty.
#
# default: false
# overwritten by: ADMIN_COUNTRY_BLOCK_UNKNOWN
#country_block_unknown = false

[clients_dashboard]
# Set to `true` to disable the client dashboard and its data endpoint.
# The dedicated page at `/auth/v1/dashboard` and the data endpoint return 404.
#
# default: false
# overwritten by: CLIENTS_DASHBOARD_DISABLE
#disable = false

# The client dashboard lists enabled clients with a configured `client_uri`.
# The dedicated HTML page requires a valid session when `session_guard` is `true`.
# The JSON endpoint returns public clients anonymously and filters restricted clients for users.
#
# default: true
# overwritten by: CLIENTS_DASHBOARD_SESSION_GUARD
#session_guard = true

# Redirect `/` to `/auth/v1/dashboard` when the dashboard is enabled and access
# is allowed. Otherwise `/` continues to `/auth/v1/`.
#
# default: false
# overwritten by: CLIENTS_DASHBOARD_ROOT_REDIRECT
#root_redirect = false

[auth_providers]
# With an `idp_hint=<provider id>` in an `/oidc/authorize` request, the backend
# sends the browser straight on to that upstream provider, instead of rendering
# the login page first, which then forwards to it. This saves the flash of the
# login page. When a consent must be asked for first, the login page is still
# rendered, and an `idp_hint` naming an unknown or disabled provider is an error.
#
# CAUTION: this removes Rauthy's protection against login CSRF for these logins.
# Without it, a crafted link can make the browser of a victim finish a login at
# the upstream provider as an identity the attacker controls, which logs the
# victim into the client as the attacker. Only enable this if EVERY configured
# upstream provider has its own login CSRF protection. A single one without it
# is enough, and the failure is silent. It also skips the Proof-of-Work that
# limits how cheaply the public upstream login can be started.
#
# default: false
# overwritten by: AUTH_PROVIDERS_SERVER_SIDE_HINT
#server_side_hint = false

[atproto]
# Set to `true` to enable the ATProto provider. If the public URL is
# 'localhost' it should be changed to '127.0.0.1', if `dev_mode = true`
# this also applies for the `provider_callback_url`.
#
# default: false
# overwritten by: ATPROTO_ENABLE
#enable = false
# If `true`, a new account is created on the first ATProto login. Mimics
# the `auto_onboarding` option of the other auth providers.
#
# default: false
# overwritten by: ATPROTO_AUTO_ONBOARDING
#auto_onboarding = false

[auth_headers]
# You can enable authn/authz headers which would be added to the
# response of the `/auth/v1/oidc/forward_auth` endpoint. When set to
# `true`, the headers below will be added to authenticated requests.
# These could be used on legacy downstream applications, that don't
# support OIDC on their own.
#
# However, be careful when using this, since this kind of authn/authz
# has a lot of pitfalls out of the scope of Rauthy.
#
# default: false
# overwritten by: AUTH_HEADERS_ENABLE
#enable = false

# If additionally, the preferred username header should be enabled.
# This requires an additional DB lookup each time and is therefore
# disabled by default.
#
# default: false
# overwritten by: AUTH_HEADERS_ENABLE_PREF_USERNAME
#enable_pref_username = false

# If `true`, the values of all auth headers are percent-encoded
# (UTF-8, like URLs), so that non-ASCII characters, for instance
# in names, can be passed safely through proxies and backends.
# Only non-ASCII bytes, control characters and `%` itself are
# encoded, other ASCII characters like spaces and commas stay the
# same. Decode the values once as UTF-8 on the receiving side
# (a `+` is not a space here).
#
# default: false
# overwritten by: AUTH_HEADERS_PERCENT_ENCODE
#percent_encode = false

# Configure the header names being used for the different values. You
# can change them to your needs, if you cannot easily change your
# downstream apps.
#
# default: x-forwarded-user
# overwritten by: AUTH_HEADER_USER
#user = 'x-forwarded-user'
# default: x-forwarded-user-roles
# overwritten by: AUTH_HEADER_ROLES
#roles = 'x-forwarded-user-roles'
# default: x-forwarded-user-groups
# overwritten by: AUTH_HEADER_GROUPS
#groups = 'x-forwarded-user-groups'
# default: x-forwarded-user-email
# overwritten by: AUTH_HEADER_EMAIL
#email = 'x-forwarded-user-email'
# default: x-forwarded-user-email-verified
# overwritten by: AUTH_HEADER_EMAIL_VERIFIED
#email_verified = 'x-forwarded-user-email-verified'
# default: x-forwarded-user-family-name
# overwritten by: AUTH_HEADER_FAMILY_NAME
#family_name = 'x-forwarded-user-family-name'
# default: x-forwarded-user-given-name
# overwritten by: AUTH_HEADER_GIVEN_NAME
#given_name = 'x-forwarded-user-given-name'
# default: x-forwarded-user-mfa
# overwritten by: AUTH_HEADER_MFA
#mfa = 'x-forwarded-user-mfa'

# default: x-forwarded-user-pref-username
# overwritten by: AUTH_HEADER_PREF_USERNAME
#preferred_username = 'x-forwarded-user-pref-username'

[backchannel_logout]
# The maximum amount of retries made for a failed backchannel logout.
# Failed backchannel logouts will be retried every 60 - 90 seconds
# from all cluster nodes. The timeout between retries is randomized
# to avoid overloading clients. It will be executed on each cluster
# member to increase the chance of a successful logout in case of
# network segmentations.
#
# default: 100
# overwritten by: BACKCHANNEL_LOGOUT_RETRY_COUNT
#retry_count = 100

# The lifetime / validity for Logout Tokens issued by Rauthy.
# These Logout Tokens are being generated during OIDC
# Backchannel Logout requests to configured clients. The token
# lifetime should be as short as possible and at most 120 seconds.
#
# type: duration
# default: '30s'
# overwritten by: LOGOUT_TOKEN_LIFETIME
#token_lifetime = '30s'

# You can allow a clock skew during the validation of Logout Tokens,
# when Rauthy is being used as a client for an upstream auth
# provider that uses backchannel logout.
#
# type: duration
# default: '5s'
# overwritten by: LOGOUT_TOKEN_ALLOW_CLOCK_SKEW
#allow_clock_skew = '5s'

# The maximum allowed lifetime for Logout Tokens. This value is
# a security check for upstream auth providers. If Rauthy
# receives a Logout Token, it will check and validate, that the
# difference between `iat` and `exp` is not greater than
# `allowed_token_lifetime`. This means Rauthy will reject Logout
# Tokens from clients with a way too long validity and therefore
# poor implementations. The RFC states that tokens should be
# valid for at most 120 seconds.
#
# type: duration
# default: '120s'
# overwritten by: LOGOUT_TOKEN_ALLOWED_LIFETIME
#allowed_token_lifetime = '120s'

# CAUTION: Only enable this if you know what you are doing.
# Allow the backchannel logout endpoint of clients to use plain
# `http://` instead of only `https://`.
#
# default: false
# overwritten by: BACKCHANNEL_DANGER_ALLOW_HTTP
#danger_allow_http = false

# CAUTION: Only enable this if you know what you are doing.
# Disable TLS certificate validation for the backchannel logout
# endpoint of clients, e.g. for self-signed certificates in
# internal setups.
#
# default: false
# overwritten by: BACKCHANNEL_DANGER_ALLOW_INSECURE
#danger_allow_insecure = false

[bootstrap]
# If set, the email of the default admin will be changed during
# the initialization of an empty production database.
#
# default: 'admin@localhost'
# overwritten by: BOOTSTRAP_ADMIN_EMAIL
#admin_email = 'admin@localhost'

# If set, this plain text password will be used for the initial
# admin password instead of generating a random password.
#
# default: random -> see logs on first start
# overwritten by: BOOTSTRAP_ADMIN_PASSWORD_PLAIN
#password_plain = '123SuperSafe'

# If set, this will take the Argon2ID hashed password during the
# initialization of an empty production database. If both
# `password_plain` and `password_argon2id` are set, the hashed
# version will always be prioritized.
#
# default: random -> see logs on first start
# overwritten by: BOOTSTRAP_ADMIN_PASSWORD_ARGON2ID
#password_argon2id = '$argon2id$v=19$m=32768,t=3,p=2$mK+3taI5mnA+Gx8OjjKn5Q$XsOmyvt9fr0V7Dghhv3D0aTe/FjF36BfNS5QlxOPep0'

# You can provide a single API Key during the initial prod database
# bootstrap. This legacy config value must match the format and pass validation.
# Prefer `api_keys.json` in `bootstrap_dir` for new deployments.
# You need to provide it as a base64 encoded JSON in the format:
#
# ```
# struct ApiKeyRequest {
#     /// Validation: `^[a-zA-Z0-9_-/]{2,24}$`
#     name: String,
#     /// Unix timestamp in seconds
#     exp: Option<i64>,
#     access: Vec<ApiKeyAccess>,
# }
#
# struct ApiKeyAccess {
#     group: AccessGroup,
#     access_rights: Vec<AccessRights>,
# }
#
# enum AccessGroup {
#     Blacklist,
#     Clients,
#     Events,
#     Generic,
#     Groups,
#     Roles,
#     Secrets,
#     Sessions,
#     Scopes,
#     UserAttributes,
#     Users,
#     Pam,
# }
#
# #[serde(rename_all="lowercase")]
# enum AccessRights {
#     Read,
#     Create,
#     Update,
#     Delete,
# }
# ```
#
# You can use the `api_key_example.json` from `/` as
# an example. Afterward, just
# `base64 api_key_example.json | tr -d '\n'`
#
# overwritten by: BOOTSTRAP_API_KEY
#api_key = 'ewogICJuYW1lIjogImJvb3RzdHJhcCIsCiAgImV4cCI6IDE3MzU1OTk2MDAsCiAgImFjY2VzcyI6IFsKICAgIHsKICAgICAgImdyb3VwIjogIkNsaWVudHMiLAogICAgICAiYWNjZXNzX3JpZ2h0cyI6IFsKICAgICAgICAicmVhZCIsCiAgICAgICAgImNyZWF0ZSIsCiAgICAgICAgInVwZGF0ZSIsCiAgICAgICAgImRlbGV0ZSIKICAgICAgXQogICAgfSwKICAgIHsKICAgICAgImdyb3VwIjogIlJvbGVzIiwKICAgICAgImFjY2Vzc19yaWdodHMiOiBbCiAgICAgICAgInJlYWQiLAogICAgICAgICJjcmVhdGUiLAogICAgICAgICJ1cGRhdGUiLAogICAgICAgICJkZWxldGUiCiAgICAgIF0KICAgIH0sCiAgICB7CiAgICAgICJncm91cCI6ICJHcm91cHMiLAogICAgICAiYWNjZXNzX3JpZ2h0cyI6IFsKICAgICAgICAicmVhZCIsCiAgICAgICAgImNyZWF0ZSIsCiAgICAgICAgInVwZGF0ZSIsCiAgICAgICAgImRlbGV0ZSIKICAgICAgXQogICAgfQogIF0KfQ=='

# The secret for the above defined bootstrap API Key.
# This must be at least 64 alphanumeric characters long.
# You will be able to use that key afterward with setting
# the `Authorization` header:
#
# `Authorization: API-Key <your_key_name_from_above>$<this_secret>`
#
# overwritten by: BOOTSTRAP_API_KEY_SECRET
#api_key_secret = 'twUA2M7RZ8H3FyJHbti2AcMADPDCxDqUKbvi8FDnm3nYidwQx57Wfv6iaVTQynMh'

# Generated bootstrap secrets are written to this encrypted
# local container before their matching database rows are
# inserted. Later bootstrap phases use it for generated
# client secrets, user passwords, and API-key secrets that
# cannot be reconstructed from the database after insertion.
#
# The file is a single AEAD-encrypted JSON payload. The expiry
# deadline lives inside that encrypted payload, so expiry
# checks decrypt the container first.
#
# If unset, the default is `${cluster.data_dir}/bootstrap.secrets.enc`.
#
# overwritten by: BOOTSTRAP_GENERATED_SECRETS_FILE
#generated_secrets_file = 'data/bootstrap.secrets.enc'

# Duration before generated bootstrap secrets are purged.
# The default keeps first-start credentials available briefly
# for local extraction. Set to `0` to disable expiry and runtime
# auto-purge.
#
# type: duration
# default: '10m'
# overwritten by: BOOTSTRAP_GENERATED_SECRETS_TTL
#generated_secrets_ttl = '10m'

# If set to `true`, the `clients.json`, `groups.json`,
# `roles.json` and `scopes.json` inside `bootstrap_dir` are
# re-applied on every start, and not only against an empty
# database. Missing entries are created, changed entries are
# updated. Nothing is deleted, unless a `managed.json` in
# `bootstrap_dir` lists it and it is gone from its file. Only
# the primary node does this. Changes to the files need a
# restart to be applied. Check the book for the details.
#
# default: false
# overwritten by: BOOTSTRAP_RECONCILE
#reconcile = false

# This is the directory where the bootstrap logic will look for
# additional bootstrapping data. It will expect JSON files with
# fixed names inside this folder. If it finds any of them, it will
# try to parse and apply them during the bootstrapping process.
#
# The following files will be parsed in the given directory:
# - api_keys.json
# - roles.json
# - groups.json
# - scopes.json
# - user_attributes.json
# - users.json
# - clients.json
#
# For information about the structure and the applied validations,
# check `src/data/src/migration/bootstrap/types.rs`, and the
# `bootstrap/*.json` files for examples.
#
# default: 'bootstrap'
# overwritten by: BOOTSTRAP_DIR
#bootstrap_dir = 'bootstrap'

[cluster]
# Can be set to 'k8s' to try to split off the node id from the hostname
# when Hiqlite is running as a StatefulSet inside Kubernetes.
#
# default: unset
# overwritten by: HQL_NODE_ID_FROM
#node_id_from = "k8s"

# The node id must exist in the nodes and there must always be
# at least a node with ID 1
# Will be ignored if `node_id_from = k8s`
#
# At least `node_id_from` or `node_id` are required.
#
# default: 0 (invalid)
# overwritten by: HQL_NODE_ID
node_id = 1

# All cluster member nodes.
# Each array value must have the following format:
# `id addr_raft addr_api`
#
# default: ["1 localhost:8100 localhost:8200"]
# overwritten by: HQL_NODES
nodes = ["1 localhost:8100 localhost:8200"]

# A node 1 without any Raft state asks the other nodes before it forms
# a new cluster. If none of them is reachable for 10 seconds, it forms
# the cluster alone, because that is how a fresh cluster started one
# node after the other looks. A node 1 that lost its data during a full
# outage looks the same, and forming a new cluster then splits it off
# from the data the other nodes still hold. Set this to never form a
# cluster without peers: all nodes must then be started together
# (e.g. `podManagementPolicy: Parallel`), and recovering from node 1
# alone needs it unset for that start.
#
# default: false
# overwritten by: HQL_INIT_REQUIRE_PEERS
#init_require_peers = false

# You can set the listen addresses for both the API and Raft servers.
# These need to somewhat match the definition for the `nodes` above,
# with the difference, that a `node` address can be resolved via DNS,
# while the listen addresses must be IP addresses.
#
# The default for both of these is "0.0.0.0" which makes them listen
# on all interfaces.
# overwritten by: HQL_LISTEN_ADDR_API
#listen_addr_api = "0.0.0.0"
# overwritten by: HQL_LISTEN_ADDR_RAFT
#listen_addr_raft = "0.0.0.0"

# The data dir hiqlite will store raft logs and state machine data in.
#
# default: data
# overwritten by: HQL_DATA_DIR
#data_dir = "data"

# The file name of the SQLite database in the state machine folder.
#
# default: hiqlite.db
# overwritten by: HQL_FILENAME_DB
#filename_db = "hiqlite.db"

# If set to `true`, all SQL statements will be logged for debugging
# purposes.
#
# default: false
# overwritten by: HQL_LOG_STATEMENTS
#log_statements = false

# The size of the internal cache for prepared statements.
#
# default: 1000
#prepared_statement_cache_capacity = 1000

# The size of the pooled connections for local database reads.
#
# Do not confuse this with a pool size for network databases, as it
# is much more efficient. You can't really translate between them,
# because it depends on many things, but assuming a factor of 10 is
# a good start. This means, if you needed a (read) pool size of 40
# connections for something like a postgres before, you should start
# at a `read_pool_size` of 4.
#
# Keep in mind that this pool is only used for reads and writes will
# travel through the Raft and have their own dedicated connection.
#
# default: 4
# overwritten by: HQL_READ_POOL_SIZE
#read_pool_size = 4

# Setting for Raft Log syncing / flushing.
#
# This value is probably the most important, depending on your needs.
# It has a huge impact on both performance and consistency.
#
# You can set 3 different levels:
# - immediate
# - immediate_async
# - interval_<time_ms> (e.g. interval_200)
#
# If you run a single instance "Cluster", you most probably want
# `immediate` to have the highest degree of consistency. If set
# to `immediate`, the Raft will block until data has been flushed
# to disk. This is especially important for a single instance
# deployment, because there is no way to recover state from other
# nodes or re-sync a maybe corrupted WAL file.
# `immediate` has a very huge negative impact on throughput, and
# it puts a lot of stress on your disk, which is important to
# consider for SSDs.
#
# `immediate_async` puts the same amount of stress on your SSD
# and flushed all buffers to disk immediately after a single
# Raft Log was saved. Unlike `immediate` however, it does not
# wait for completion and directly returns `success` to the
# Raft Engine. You have a bit less consistency guarantees in
# exchange for basically the same throughput as with `interval`
# syncing.
#
# The `interval_<ms>` option will not flush immediately. Flushes
# will be triggered by an external ticker task top flush buffers
# every <ms> ms, and then only if buffers are dirty, meaning if
# any data has been updated since the last sync. This setting
# has the highest throughput and puts the lowest amount of stress
# on your SSD.
# CAUTION: You probably never want to use this setting for a
# single instance, since it may be the case that if you are
# unlucky and your app crashes before buffers are synced, that
# your WAL file might end up being corrupted. Even though very
# unlikely in real world (can be force-produced though), you
# would need to re-sync from a healthy cluster member in such
# a case, if the automactic WAL repair does not succeed.
#
# default: immediate_async
# overwritten by: HQL_LOG_SYNC
#log_sync = "immediate_async"

# Hiqlite WAL files (when not using the `rocksdb` feature) will
# always have a fixed size, even when they are still "empty", to
# reduce disk operations while writing. You can set the WAL size
# in bytes. The default value is 2 MB, while the minimum size is
# 8 kB.
#
# default: 2097152
# overwritten by: HQL_WAL_SIZE
#wal_size = 2097152

# Set to `false` to store Cache WAL files + Snapshots in-memory only.
# If you run a Cluster, a Node can re-sync cache data after a restart.
# However, if you restart too quickly or shut down the whole cluster,
# all your cached data will be gone.
# In-memory only hugegly increases the throughput though, so it
# depends on your needs, what you should prefer.
#
# default: true
# overwritten by: HQL_CACHE_STORAGE_DISK
#cache_storage_disk = true

# Sets the limit when the Raft will trigger the creation of a new
# state machine snapshot and purge all logs that are included in
# the snapshot.
# Higher values can achieve more throughput in very write heavy
# situations but will end up in more disk usage and longer
# snapshot creations / log purges.
#
# default: 100000
# overwritten by: HQL_LOGS_UNTIL_SNAPSHOT
#logs_until_snapshot = 100000

# If given, these keys / certificates will be used to establish
# TLS connections between nodes.
#
# values are optional, overwritten by: HQL_TLS_{RAFT|API}_{KEY|CERT}
# overwritten by: HQL_TLS_RAFT_KEY
#tls_raft_key = "tls/tls.key"
# overwritten by: HQL_TLS_RAFT_CERT
#tls_raft_cert = "tls/tls.crt"
#tls_raft_danger_tls_no_verify = true

# overwritten by: HQL_TLS_API_KEY
#tls_api_key = "tls/tls.key"
# overwritten by: HQL_TLS_RAFT_KEY
#tls_api_cert = "tls/tls.crt"
#tls_api_danger_tls_no_verify = true

# The `tls_auto_certificates` will generate self-signed TLS
# certificates for internal Raft and API traffic. Clients will
# simply not validate the certificates for ease of use because
# they don't have to. They do a 3-way handshake anyway, which
# validates both client and server without the secret ever being
# sent over the network.
#
# If you specify specific certificates with either `tls_raft_*` or
# `tls_api_*`, they will be used instead.
#
# default: false
# overwritten by: HQL_TLS_AUTO_CERTS
#tls_auto_certificates = false

# Secrets for Raft internal authentication as well as for the API.
# These must be at least 16 characters long and you should provide
# different ones for both variables.
#
# default: not set - required
# overwritten by: HQL_SECRET_RAFT
secret_raft = "SuperSecureSecret1337"
# default: not set - required
# overwritten by: HQL_SECRET_API
secret_api = "SuperSecureSecret1337"

# Configures the initial delay in seconds that should be applied
# to `<API>/health` checks. During the first X seconds after node
# start, health checks will always return true to solve a chicken-
# and-egg problem when you want to cold-start a cluster while
# relying on `readinessProbe` checks.
#
# type: duration
# default: '30s'
# overwritten by: HQL_HEALTH_CHECK_DELAY
#health_check_delay = '30s'

# When the auto-backup task should run.
# Accepts cron syntax:
# "sec min hour day_of_month month day_of_week year"
#
# default: "0 30 2 * * * *"
# overwritten by: HQL_BACKUP_CRON
#backup_cron = "0 30 2 * * * *"

# Backups older than the configured days will be cleaned up on S3
# after the backup cron job `backup_cron`.
#
# type: duration
# default: '30d'
# overwritten by: HQL_BACKUP_KEEP_FOR
backup_keep_for = '30d'

# Backups older than the configured days will be cleaned up locally
# after each `Client::backup()` and the cron job `HQL_BACKUP_CRON`.
#
# type: duration
# default: '3d'
# overwritten by: HQL_BACKUP_KEEP_FOR_LOCAL
backup_keep_for_local = '3d'

# If you ever need to restore from a backup, the process is simple.
# 1. Have the cluster shut down. This is probably the case anyway, if
#    you need to restore from a backup.
# 2. Provide a backup file name on S3 storage with the
#    `HQL_BACKUP_RESTORE` value with prefix `s3:` (encrypted), or a file
#    on disk (plain sqlite file) with the prefix `file:`.
# 3. Start up the cluster again.
# 4. After the restart, make sure to remove the HQL_BACKUP_RESTORE
#    env value.
#
# CAUTION: can only be set via ENV VAR temporarily
#HQL_BACKUP_RESTORE=

# The Hiqlite backup restore process checks the `_metadata` table
# in backups as an integrity check. If you however want to "restore"
# from an already existing default SQLite file, you can disable
# this validation to make the restore process succeed anyway.
# To do so, set `HQL_BACKUP_SKIP_VALIDATION=true`.
#
# CAUTION: can only be set via ENV VAR temporarily
#HQL_BACKUP_SKIP_VALIDATION=

# Access values for the S3 bucket where backups will be pushed to.
# overwritten by: HQL_S3_URL
#s3_url = "https://s3.example.com"
# overwritten by: HQL_S3_BUCKET
#s3_bucket = "my_bucket"
# overwritten by: HQL_S3_REGION
#s3_region = "my_region"
# overwritten by: HQL_S3_PATH_STYLE
#s3_path_style = true
# overwritten by: HQL_S3_KEY
#s3_key = "my_key"
# overwritten by: HQL_S3_SECRET
#s3_secret = "my_secret"

# The password for the dashboard as b64 encoded Argon2ID hash.
# If left empty, the Dashboard will not be exposed.
#
# '123SuperMegaSafe' in this example
# overwritten by: HQL_PASSWORD_DASHBOARD
#password_dashboard = "JGFyZ29uMmlkJHY9MTkkbT0zMix0PTIscD0xJE9FbFZURnAwU0V0bFJ6ZFBlSEZDT0EkTklCN0txTy8vanB4WFE5bUdCaVM2SlhraEpwaWVYOFRUNW5qdG9wcXkzQQ=="

# Can be set to `true` during local dev and testing to issue
# insecure cookies
#
# default: false
# overwritten by: HQL_INSECURE_COOKIE
#insecure_cookie = false

# To guarantee the stabiliy of your Raft cluster, you can
# rate-limit all write operations to the Raft (excluding
# management overhead). This is in request per second. It
# guarantees that the cluster can never be overwhelmed
# because maybe the disks cannot keep up. Usually, when
# this happens, you would see dropped or missing heartbeats
# and errors that the leader is down, even when the cluster
# is healthy.
# The burst can usually be 2-2x the rps.
#
# default: not set
# overwritten by: HQL_RL_CACHE_RPS
#rate_limit_cache_rps = 50000
# overwritten by: HQL_RL_CACHE_BURST
#rate_limit_cache_burst = 100000
# overwritten by: HQL_RL_DB_RPS
#rate_limit_db_rps = 100000
# overwritten by: HQL_RL_DB_BURST
#rate_limit_db_burst = 200000

# You can reset the Raft Logs + Metadata when set to
# `true`. This can be helpful, if you e.g. run a single
# instance "cluster" and encountered an unrecoverable
# error at startup, like e.g. a corrupted Raft Logs volume.
# If you have an HA cluster though, in such a situation,
# a volume cleanup for the broken node and clean cluster
# re-join + sync is always preferred and the safer option.
#
# Another situation where this option can be used, if you
# want to trigger a Log ID roll-over and for some reason,
# you either cannot or do not want to apply a backup to
# achieve this. This may only be necessary if your Log ID
# almost reached `18446744073709551615`, which in reality
# will probably never happen in less than 10 years.
# Applying a backup at that point is still the safer
# option, because it is not possible to make a mistake,
# as long as you wait for it to finish.
#
# Be VERY CAREFUL with this option! If used incorrectly,
# you can destroy a Raft cluster and end up with an
# inconsistent state, so your only chance last chance
# is to either re-create the whole cluster, or apply a
# backup.
#
# This option will leave the state machine in place,
# but delete Raft WAL, Metadata and Snapshots!
# Local backups will be left in place.
#
# This option should be seen as a last resort.
# USE WITH CARE!
#
# !!!
# This value only exists here for completeness.
# You can only set it via ENV to be able to remove it
# immediately again after a start.
# !!!
#
# default: false
#HQL_DANGER_RAFT_STATE_RESET=true

[consent]
# Set to `true` to ask users for their consent to a client on the
# login page. The consent content comes from `[[consent.sources]]`
# below, the client's consent source in the Admin UI, or the
# built-in one, which shows the requested scopes. Without it,
# configured `[[consent.sources]]` log a warning at startup.
#
# While it is enabled:
# - the login page asks for consent, the Admin UI included: a login
#   whose user is not proven yet, which includes one forced by
#   `prompt=login` or an exceeded `max_age`, always shows the
#   consent block, while a valid session, or a valid MFA cookie for
#   the user the form signs in, skips it only when the user's
#   consent grant for the client and `resource` covers the
#   requested scopes for the current consent content and there is
#   no `prompt=consent`. With `prompt=none`, an uncovered request is
#   answered with `consent_required`. The client's `default_scopes`
#   are always accepted, other requested scopes can be declined.
#   The grant is stored with the time, IP and user agent of the
#   login.
# - the authorization code exchange, FedCM and a refresh require the
#   user's consent grant for the client (password, device code and
#   token exchange tokens issued by this version are exempt). FedCM
#   has no consent screen: it needs a grant from an earlier login
#   on the login page.
# - a client deletion also deletes all legacy refresh tokens (issued
#   before refresh tokens were bound to a client) of all users, and a
#   user's consent revoke also deletes that user's legacy refresh
#   tokens.
# - every non-exempt refresh token without a consent grant is
#   deleted, and its access token revoked, on its next refresh.
#   Turning the flag off again does not restore them.
#
# default: false
# overwritten by: CONSENT_ENABLE
#enable = false

# Lifetime of cached consent content fetched from a remote consent
# source (see `[[consent.sources]]` below and the per-client
# consent source in the Admin UI). Accepts Durations like '60s',
# '10m', '1h', or an Integer as seconds. Only the TOML value takes
# a bare Integer, the env var needs a unit, e.g. `3600s`.
# Must be at least 1s.
# A failed fetch is cached as well, for `min(content_cache_ttl, 60s)`,
# so an unavailable source is not requested on every lookup.
#
# default: 1h
# overwritten by: CONSENT_CONTENT_CACHE_TTL
#content_cache_ttl = '1h'

# Remote consent sources are configured by an admin, so the source
# itself may resolve to a loopback, private or otherwise non-public
# address, unlike ephemeral client documents, and may redirect to
# another one. A redirect from a source on a public address into
# the internal network is refused. Consent source fetches follow
# redirects only to https, never use system proxies and time out
# after 3 seconds.

#[[consent.sources]]
# The consent source per RFC 8707 resource indicator, with
# precedence over the client's own consent source.
#
# NOTE: This is an array value, and you can specify it multiple
# times for different resources. Each `resource` may only exist
# once.
#
# The resource indicator, an absolute URI without a fragment.
# It is matched verbatim against the requested `resource` and
# must only contain the characters allowed there:
# [a-zA-Z0-9,.:/_\-&?=~!$'()*+%@]
#resource = 'https://api.example.com'
# Either `local` for the built-in consent content (the requested
# scopes), or an `https://` URL of at most 1024 bytes of the
# `resource` characters above, without userinfo, fragment or a
# `lang` query key in any case or form (`LANG`, `lang[]`,
# `lang.x`, `l%61ng`, ...). Rauthy fetches
# `GET <url>?lang=<BCP47 language>` and expects:
# {
#   "name": "Example API",
#   "scopes": {
#     "data.read": {
#       "title": "Read your data",
#       "description": "...",
#       "warning": false
#     }
#   },
#   "intro": "...",
#   "terms_url": "https://example.com/terms"
# }
# The `lang=en` response is required and the default: the
# response for the user's language is used, the `lang=en` one
# if that is unavailable.
# All fields are shown as plain text: HTML in a scope
# `description` is not rendered, only its text is shown.
# The version of the consent content is the hash of the content
# as shown: the name, intro, terms_url and the requested scopes
# with their title, description and warning (the warnings of
# the `lang=en` response are shown in every language). The hash
# covers the field values as received, HTML markup included, so
# an edit that only changes the markup asks for consent again.
# Any edit to a shown field asks for consent again, an edit to a
# scope that was not requested does not. A user who switches the
# language may be asked again.
# If the `lang=en` response is unavailable or invalid, the
# built-in content is used instead.
# These fallbacks change the version as well and may ask again:
# the built-in content while `lang=en` is unavailable or
# invalid, and the `lang=en` content while the translation is
# unavailable.
#source = 'local'
# The name of the resource shown on the consent screen. It wins
# over the `name` of a remote consent document, which is only
# used for a client's own consent source from the Admin UI.
#name = 'Example API'

[cred_stuff_detection]
## This section contains values for the credential stuffing
## detection algorithm. In most cases the defaults should be
## fine.

# Switches the detector on or off. It records every login
# attempt with a password against a non-existing email or a
# wrong password per source IP, and it blacklists that IP for
# `blacklist_duration` once `blacklist_threshold` different
# combinations appear inside `scan_window`. Set this to
# `false` when a big group of users shares one source address,
# like a corporate NAT gateway, where the detector would
# blacklist all of them. A blacklist lives in the database, so
# it survives restarts until it expires.
#
# default: true
# overwritten by: CRED_STUFF_ENABLE
#enable = true

# The duration for how long an IP will be blacklisted after
# it was considered harmful, doing credential stuffing.
#
# type: duration
# default: '24h'
# overwritten by: CRED_STUFF_BLACKLIST_DUR
#blacklist_duration = '24h'

# The threshold for username / password combinations. When
# this is reached within the `scan_window` the IP will be
# blacklisted and a new warning Event will be fired.
#
# default: 15
# overwritten by: CRED_STUFF_BLACKLIST_THRES
#blacklist_threshold = 15

# The duration within the detector should operate.
# Whenever either a non-existing email or a email with a
# wrong password is sent, the combination of both will be
# hashed and stored (in-memory) for the duration of this
# value. If any new event happens within this time frame,
# the new hash will be stored as well, and then timer will
# reset to `scan_window` again. Only if not a single event
# happens during the whole duration, the values will be
# evicted.
#
# Keep in mind that when the `scan_window` is bigger than
# `blacklist_duration`, a single false login may be enough
# to blacklist an IP again, after it was removed from the
# blacklist.
#
# type: duration
# default: '3h'
# overwritten by: CRED_STUFF_SCAN_WINDOW
#scan_window = '3h'

[database]
# Hiqlite is the default database for Rauthy.
# You can opt-out and use Postgres instead by setting this
# value to `false`. Rauthy will then read the `pg_*` values
# below to establish a Postgres connection.
#
# default: true
# overwritten by: HIQLITE
hiqlite = true

# Defines the duration after which the `/health` endpoint
# includes HA quorum checks. The initial delay solves problems
# like Kubernetes StatefulSet starts that include the health
# endpoint in the scheduling routine. In these cases, the scheduler
# will not start other Pods if the first does not become healthy.
#
# This is a chicken-and-egg problem which the delay solves.
# There is usually no need to adjust this value.
#
# type: duration
# default: '30s'
# overwritten by: HEALTH_CHECK_DELAY
#health_check_delay = '30s'

# If you set `hiqlite = false` and want to use Postgres as your
# database, you need to set the following variables.
# These will be ignored as long as `hiqlite = true`.
#
# overwritten by: PG_HOST
pg_host = 'localhost'
# default: 5432
# overwritten by: PG_PORT
#pg_port = 5432
# overwritten by: PG_USER
pg_user = 'rauthy'
# overwritten by: PG_PASSWORD
pg_password = '123SuperSafe'
# default: rauthy
# overwritten by: PG_DB_NAME
#pg_db_name = 'rauthy'

# You can specifically set the TLS mode for Postgres connections.
# The default 'prefer' will try TLS first and fall back to plain
# connections once it fails. However, if you connect via UDS,
# the fallback will not work, and you max have to disable it all
# together.
#
# possible values: disable, prefer, require
# default: 'prefer'
# overwritten by: PG_TLS
#pg_tls = 'prefer'

# If your database uses a self-signed certificate, which cannot
# be verified, you might want to set this to `true`.
#
# default: false
# overwritten by: PG_TLS_NO_VERIFY
#pg_tls_no_verify = false

# Provide a custom root CA for your Postgres connections.
#
# overwritten by: PG_TLS_ROOT_CA
#pg_tls_root_ca = """
#-----BEGIN CERTIFICATE-----
#...
#-----END CERTIFICATE-----
#"""

# Max DB connections for the Postgres pool.
#
# default: 20
# overwritten by: PG_MAX_CONN
#pg_max_conn = 20

# If specified, the currently configured Database will be
# DELETED and OVERWRITTEN with a migration from the given
# database with this variable. Can be used to migrate between
# different databases.
# To migrate from Hiqlite, use the `sqlite:path/to/database.sqlite`
# format. To migrate from postgres, just set `postgres` and then
# all the
# `MIGRATE_PG_*` values below.
#
# !!! USE WITH CARE !!!
#
# Cannot be set in this config, MUST be an ENV var!
# Exists here only for completeness.
#MIGRATE_DB_FROM = sqlite:data/state_machine/db/hiqlite.db
#MIGRATE_DB_FROM = postgresql

# If `migrate_db_from = postgres`, these values are mandatory to
# open the database connection to the Postgres database you want
# to migrate away from.
# overwritten by: MIGRATE_PG_HOST
#migrate_pg_host = 'localhost'
# default: 5432
# overwritten by: MIGRATE_PG_PORT
#migrate_pg_port = 5432
# overwritten by: MIGRATE_PG_USER
#migrate_pg_user = 'rauthy'
# overwritten by: MIGRATE_PG_PASSWORD
#migrate_pg_password = '123SuperSafe'
# default: rauthy
# overwritten by: MIGRATE_PG_DB_NAME
#migrate_pg_db_name = 'rauthy'

# The interval duration in which the scheduler for expired
# users should run. If this finds expired users, it invalidates
# all existing sessions and refresh tokens for this user.
#
# type: duration
# default: '1h'
# overwritten by: SCHED_USER_EXP
#sched_user_exp = '1h'

# The threshold duration after which time the user expiry
# scheduler should automatically clean up expired users. If not
# set at all, expired users will never be cleaned up automatically.
#
# type: duration
# default: disabled / not set
# overwritten by: SCHED_USER_EXP_DELETE
#sched_user_exp_delete = '5d'

[device_grant]
# The lifetime duration of auth codes for the Device Authorization
# Grant flow. You may increase the default of 300 seconds, if you have
# "slow users" and they are simply not fast enough with the verification.
#
# type: duration
# default: '5m'
# overwritten by: DEVICE_GRANT_CODE_LIFETIME
#code_lifetime = '5m'

# The length of the `user_code` the user has to enter manually for
# auth request validation. This must be < 64 characters.
#
# default: 8
# overwritten by: DEVICE_GRANT_USER_CODE_LENGTH
#user_code_length = 8

# Specifies the rate-limit duration per IP for starting new Device
# Authorization Grant flows. This is especially important for public
# clients, because a code request for this flow will actually create
# cached data. If this happened on an unrestricted, open endpoint,
# the application could easily be DoS'ed.
# If you use the `device_code` grant with confidential clients only,
# you can leave this unset, which will not rate-limit the endpoint.
#
# type: duration
# default: not set
# overwritten by: DEVICE_GRANT_RATE_LIMIT
#rate_limit = '10m'

# The interval duration which devices are told to use when they
# poll the token endpoint during Device Authorization Grant flow.
#
# type: duration
# default: '5s'
# overwritten by: DEVICE_GRANT_POLL_INTERVAL
#poll_interval = '5s'

# You can define a global lifetime duration for refresh tokens issued
# from a Device Authorization Grant flow. You might want to have a
# higher lifetime than normal refresh tokens, because they might be
# used in IoT devices which may be offline for longer periods of time.
#
# type: duration
# default: '3d'
#' overwritten by: DEVICE_GRANT_REFRESH_TOKEN_LIFETIME
#refresh_token_lifetime = '3d'

[dpop]
# May be set to 'false' to disable forcing the usage of DPoP nonce's.
#
# default: true
# overwritten by: DPOP_FORCE_NONCE
#force_nonce = true

# Lifetime duration for DPoP nonces. These are used to limit the
# lifetime of a client's DPoP proof. Do not set lower than 30 seconds
# to avoid too many failed client token requests.
#
# type: duration
# default: '15m'
# overwritten by: DPOP_NONCE_EXP
#nonce_exp = '15m'

[dynamic_clients]
# If set to `true`, dynamic client registration will be enabled.
# Only activate this, if you really need it, and you know, what
# you are doing. The dynamic client registration without further
# restriction will allow anyone to register new clients, even
# bots and spammers, and this may create security issues, if not
# handled properly and your users just login blindly to any client
# they get redirected to.
#
# default: false
# overwritten by: ENABLE_DYN_CLIENT_REG
#enable = false

# The allowed scopes separated by ' ' for dynamic clients.
#
# default: ['openid', 'profile', 'email', 'groups']
# overwritten by: DYN_CLIENT_ALLOWED_SCOPES - single String, \n separated values
#allowed_scopes = ['openid', 'profile', 'email', 'groups']

# The default scopes separated by ' ' for dynamic clients.
#
# default: ['openid']
# overwritten by: DYN_CLIENT_DEFAULT_SCOPES - single String, \n separated values
#default_scopes = ['openid']

# RFC 8707 resource indicators a dynamically registered client may request. A
# dynamic client cannot declare `allowed_resources` itself, so without this it can
# never request a `resource`; an MCP client, which must send one, would otherwise
# get `invalid_target`. Resolved from the live config on every request and never
# stored with the client. Entries are matched verbatim. An empty list keeps the
# default deny.
#
# default: []
# overwritten by: DYN_CLIENT_ALLOWED_RESOURCES - single String, \n separated values
#allowed_resources = []

# The algorithm the access and id tokens of a dynamic client are signed with,
# when its registration requests none. RFC 7591 has no field for the access token
# algorithm, so most dynamic clients, MCP clients among them, request none and get
# this value. Set it to what your resource servers accept, e.g. 'RS256'.
# One of: RS256, RS384, RS512, EdDSA, Ed25519, ML-DSA-44, ML-DSA-65
# (ML-DSA needs `access.pqc_signatures_enabled = true`).
#
# default: 'EdDSA'
# overwritten by: DYN_CLIENT_DEFAULT_TOKEN_ALG
#default_token_alg = 'EdDSA'

# If specified, this secret token will be expected during
# dynamic client registrations to be given as a
# `Bearer <DYN_CLIENT_REG_TOKEN>` token. Needs to be communicated
# in advance.
#
# default: <empty>
# overwritten by: DYN_CLIENT_REG_TOKEN
#reg_token = '123SuperSafeToken'

# The default token lifetime duration for a dynamic client
# that will be set during the registration.
# This value can be modified manually after registration via
# the Admin UI like for any other client.
#
# type: duration
# default: '30m'
# overwritten by: DYN_CLIENT_DEFAULT_TOKEN_LIFETIME
#default_token_lifetime = '30m'

# If set to 'true', client secret and registration token will be
# automatically rotated each time a dynamic client updates itself
# via the PUT endpoint. This is the only way that secret rotation
# could be automated safely.
# However, this is not mandatory by RFC and it may lead to errors,
# if the dynamic clients are not implemented properly to check for
# and update their secrets after they have done a request.
# If you get into secret-problems with dynamic clients, you should
# update the client to check for new secrets, if this is under your
# control. If you cannot do anything about it, you might set this
# value to 'false' to disable secret rotation.
#
# default: true
# overwritten by: DYN_CLIENT_SECRET_AUTO_ROTATE
#secret_auto_rotate = true

# This scheduler will be running in the background if
# `ENABLE_DYN_CLIENT_REG=true`. It will auto-delete dynamic clients,
# that have been registered and not been used in the following
# `DYN_CLIENT_CLEANUP_THRES` hours.
# Since a dynamic client should be used right away, this should never
# be a problem with "real" clients, that are not bots or spammers.
#
# type: duration
# default: '1h'
# overwritten by: DYN_CLIENT_CLEANUP_INTERVAL
#cleanup_interval = '1h'

# The threshold for newly registered dynamic clients cleanup, if
# not being used within this timeframe. This is a helper to keep
# the database clean if you are not using any `DYN_CLIENT_REG_TOKEN`.
# The threshold should be specified in minutes. Any client that has
# not been used within this time after the registration will be
# automatically deleted.
#
# Note: This scheduler will only run if you have not set any
# `DYN_CLIENT_REG_TOKEN`.
#
# type: duration
# default: '1h'
# overwritten by: DYN_CLIENT_CLEANUP
#cleanup_threshold = '1h'

# Defines the duration after which an inactive dynamic client will be
# cleaned up. This applies to clients that have been used at least once but
# have not been active since then.
#
# WARNING: This will permanently delete client registrations.
#
# type: duration
# default: not set (disabled)
# overwritten by: DYN_CLIENT_CLEANUP_INACTIVE_THRESHOLD
#cleanup_inactive_threshold = '1h'

# The rate-limiter timeout for dynamic client registration.
# This is the timeout duration preventing an IP from registering
# another dynamic client if no `DYN_CLIENT_REG_TOKEN` is set.
# With a `DYN_CLIENT_REG_TOKEN`, the rate-limiter will not be applied.
#
# type: duration
# default: '1h'
# overwritten by: DYN_CLIENT_RATE_LIMIT_REG
#rate_limit_reg = '1h'

[email]
# This contact information will be added to the `rauthy`client
# within the anti lockout rule with each new restart.
#
# overwritten by: RAUTHY_ADMIN_EMAIL
rauthy_admin_email = 'admin@localhost'

# Will be used as the prefix for the E-Mail subject for each E-Mail
# that will be sent out to a client.
# This can be used to further customize your deployment.
#
# default: "Rauthy IAM"
# overwritten by: EMAIL_SUB_PREFIX
sub_prefix = 'Rauthy IAM'

# overwritten by: SMTP_URL
smtp_url = 'localhost'
# optional, default will be used depending on TLS / STARTTLS
# overwritten by: SMTP_PORT
#smtp_port =
# overwritten by: SMTP_USERNAME
#smtp_username =
# overwritten by: SMTP_PASSWORD
#smtp_password =
# Format: "Rauthy <rauthy@localhost>"
# default: "Rauthy <rauthy@localhost>"
# overwritten by: SMTP_FROM
#smtp_from = 'Rauthy <rauthy@localhost>'

# Configure the TLS mode for SMTP connections.
#
# The default is implicit TLS. Depending on the mode the
# proper default port will be used automatically if you
# don't overwrite via `smtp_port`.
#
# NOTE: 'danger-insecure' will allow an unencrypted and
# unauthenticated SMTP connection to an SMTP relay on e.g.
# your localhost or for development purposes. When set,
# `smtp_username` and `smtp_password` will be ignored
# and smtp_port will default to 1025.
#
# possible values: tls, starttls, danger-insecure
# default: tls
# overwritten by: SMTP_TLS_MODE
#smtp_tls_mode = 'tls'

# You usually do not need to change this value. The 'default'
# will connect via SMTP PLAIN or LOGIN, which works in almost
# all scenarios. However, you can change it to `xoauth2` to
# connect via XOAUTH2. In addition, there is also `microsoft_graph`.
# It is a custom implementation that does not use SMTP anymore,
# but instead the Microsoft Azure Graph API. You should not use
# it, unless you have no other choice or a very good reason.
#
# If you specify another value than ´default`, you must provide
# all the additional `x_oauth_*` values bwloe.
#
# possible values: 'default', 'xoauth2', 'microsoft_graph'
# default: 'default'
# overwritten by: SMTP_CONN_MODE
#smtp_conn_mode = 'default'

# These values must be given if `auth_xoauth2 = true`.
# They will be used for a `client_credentials` request
# to the `xoauth_url` to retrieve a token, that then
# will be used for authentication via SMTP XOAUTH2.
#
# overwritten by: SMTP_XOAUTH2_URL
#xoauth_url = ''
# overwritten by: SMTP_XOAUTH2_CLIENT_ID
#xoauth_client_id = ''
# overwritten by: SMTP_XOAUTH2_CLIENT_SECRET
#xoauth_client_secret = ''
# overwritten by: SMTP_XOAUTH2_SCOPE
#xoauth_scope = ''

# Only needed if `smtp_conn_mode = 'microsoft_graph'`:
# https://learn.microsoft.com/en-us/graph/api/user-sendmail?view=graph-rest-1.0&tabs=http
#
# default: not set
# overwritten by: SMTP_MICROSOFT_GRAPH_URI
#microsoft_graph_uri = ''

# The number of retries that should be done for connecting to
# the given SMTP_URL.
# When these retries are exceeded without success, Rauthy will
# panic and exit, so no E-Mail can get lost silently because of
# a missing SMTP connection.
#
# default: 3
# overwritten by: SMTP_CONNECT_RETRIES
#connect_retries = 3

# You can provide a custom Root Certificate in PEM format here,
# which then will be used for SMTP connections.
#
# default: not set
# overwritten by: SMTP_ROOT_CA
#root_ca = """
#-----BEGIN CERTIFICATE-----
#...
#-----END CERTIFICATE-----
#"""

[email.jobs]

# This section cares about email sending to users, which can
# be done via the Admin UIs user page. These settings only
# apply for custom emails sent via UI. All automatic mails like
# a new user registration will be sent immediately.

# If an open email job has not been updated for more than
# `orphaned_pickup`, it will be considered as orphaned.
# In this case, the current cluster leader can pick up this
# job and start after the last successful email sent.
#
# type: duration
# default: '5m'
# overwritten by: EMAIL_JOBS_ORPHANED_PICKUP
#orphaned_pickup = '5m'

# The interval durationat that the scheduler for orphaned
# or scheduled jobs should run and check. Smaller values
# increase precision for scheduled jobs with sacrificing a bit
# higher resource usage.
#
# type: duration
# default: '5m'
# overwritten by: EMAIL_JOBS_SCHED
#scheduler_interval = '5m'

# Configures the batch size and delay between batches of users
# for sending custom emails. The batch size configures the
# batch of users being retrieved from the DB at once. This means,
# if you have a filter on your email targets, the total amount
# of emails sent can be lower of course. Users are filtered
# on the client side to take the load off the DB.
#
# The default is pretty conservative to not have CPU and memory
# spikes if there is a huge amount of users, and to not overwhelm
# the SMTP server or reach rate limits.
# Depending on the speed of your SMTP server, the conservative
# default will handle ~5000 users in 1 hour. Even if it can
# take a higher load, be careful with sending too quickly to not
# trigger spam filters. Only increase throughput if needed.
#
# Note: If any error comes up during a batch, some users from this
# very batch may get duplicate emails when it is retried after
# being marked as orphaned.
#
# default: 3
# overwritten by: EMAIL_JOBS_BATCH_SIZE
#batch_size = 3
#
# Delay between email batches. If you set this to 0, Rauthy will
# send out emails as fast as possible. This should be avoided,
# especially for high user counts.
#
# type: duration
# default: '2s'
# overwritten by: EMAIL_JOBS_BATCH_DELAY
#batch_delay = '2s'

# Configure the time left when to send a reminder E-Mail
# before a password expiration for a user password.
#
# NOTE: When you change this value for an already running
# instance, users might receive duplicate emails.
#
# type: duration
# default: '10d'
# overwritten by: EMAIL_PWD_EXP
#password_exp = '10d'

[email.tz_fmt]

# The formatting of timestamps in emails can be configured
# depending on the users' language.
#
# You can generally use all options from
# https://docs.rs/jiff/1.1.1/jiff/fmt/strtime/index.html
#
# default: '%-d. %-m. %Y %T (%Z)'
# overwritten by: TZ_FMT_CS
#cs = '%-d. %-m. %Y %T (%Z)'
# default: '%d.%m.%Y %T (%Z)'
# overwritten by: TZ_FMT_DE
#de = '%d.%m.%Y %T (%Z)'
# default: '%m/%d/%Y %T (%Z)'
# overwritten by: TZ_FMT_EN
#en = '%m/%d/%Y %T (%Z)'
# default: '%d/%m/%Y %T (%Z)'
# overwritten by: TZ_FMT_ES
#es = '%d/%m/%Y %T (%Z)'
# default: '%d/%m/%Y %T (%Z)'
# overwritten by: TZ_FMT_FR
#fr = '%d/%m/%Y %T (%Z)'
# default: '%d/%m/%Y %T (%Z)'
# overwritten by: TZ_FMT_IT
#it = '%d/%m/%Y %T (%Z)'
# default: '%Y/%m/%d %T (%Z)'
# overwritten by: TZ_FMT_JA
#ja = '%Y/%m/%d %T (%Z)'
# default: '%d-%m-%Y %T (%Z)'
# overwritten by: TZ_FMT_NL
#nl = '%d-%m-%Y %T (%Z)'
# default: '%Y-%m-%d %T (%Z)'
# overwritten by: TZ_FMT_KO
#ko = '%Y-%m-%d %T (%Z)'
# default: '%d.%m.%Y %T (%Z)'
# overwritten by: TZ_FMT_NO
#no = '%d.%m.%Y %T (%Z)'
# default: '%d.%m.%Y %T (%Z)'
# overwritten by: TZ_FMT_PL
#pl = '%d.%m.%Y %T (%Z)'
# default: '%d/%m/%Y %T (%Z)'
# overwritten by: TZ_FMT_PT
#pt = '%d/%m/%Y %T (%Z)'
# default: '%d.%m.%Y %T (%Z)'
# overwritten by: TZ_FMT_RU
#ru = '%d.%m.%Y %T (%Z)'
# default: '%d.%m.%Y %T (%Z)'
# overwritten by: TZ_FMT_UK
#uk = '%d.%m.%Y %T (%Z)'
# default: '%d-%m-%Y %T (%Z)'
# overwritten by: TZ_FMT_ZHHANS
#zhhans = '%d-%m-%Y %T (%Z)'

# If a user has no timezone set, you can configure a
# fallback. This is useful for instance when you run a
# regional deployment.
#
# default: 'UTC'
# overwritten by: TZ_FALLBACK
#tz_fallback = 'UTC'

[encryption]
# You need to define at least one valid encryption key.
# These keys are used in various places, like for instance
# encrypting confidential client secrets in the database, or
# encryption cookies, and so on.
#
# The first part until the first `/` is the key ID.
# The ID must match '^[a-zA-Z0-9:_-]{2,20}$'
#
# The key itself begins after the first `/` has been found.
# The key must be exactly 32 bytes long, encoded as base64.
#
# You can find a more detailed explanation on how to generate
# keys in the documentation:
# 1. https://sebadob.github.io/rauthy/getting_started/k8s.html#create-and-apply-secrets
# 2. https://sebadob.github.io/rauthy/config/encryption.html
#
# You can provide multiple keys to make things like key
# rotation work. Be careful with removing old keys. Make sure
# that all secrets have been migrated beforehand.
# You can find a utility in the Admin UI to do this for you.
#
# overwritten by: ENC_KEYS - single String, \n separated values
keys = [
  'q6u26onRvXVG4427/M0NFQzhSSldCY01rckJNa1JYZ3g2NUFtSnNOVGdoU0E=',
  'bVCyTsGaggVy5yqQ/UzluN29DZW41M3hTSkx6Y3NtZmRuQkR2TnJxUTYzcjQ=',
]

# This identifies the key ID from the `ENC_KEYS` list, that
# should actively be used for new encryptions.
#
# overwritten by: ENC_KEY_ACTIVE
key_active = 'bVCyTsGaggVy5yqQ'

[ephemeral_clients]
# Can be set to 'true' to allow the dynamic client lookup via
# URLs as 'client_id's during authorization_code flow initiation.
#
# default: false
# overwritten by: ENABLE_EPHEMERAL_CLIENTS
#enable = false

# Can be set to 'true' to enable WebID functionality like needed
# for things like Solid OIDC.
#
# default: false
# overwritten by: ENABLE_WEB_ID
#enable_web_id = false

# If set to 'true', 'solid' will be added to the 'aud' claim from
# the ID token for ephemeral clients.
#
# default: false
# overwritten by: ENABLE_SOLID_AUD
#enable_solid_aud = false

# If set to 'true', MFA / Passkeys will be forced for ephemeral
# clients.
#
# default: false
# overwritten by: EPHEMERAL_CLIENTS_FORCE_MFA
#force_mfa = false

# The allowed flows for ephemeral clients.
#
# default: ['authorization_code', 'refresh_token']
# overwritten by: EPHEMERAL_CLIENTS_ALLOWED_FLOWS - single String, \n separated values
#allowed_flows = ['authorization_code', 'refresh_token']

# The allowed scopes separated by ' ' for ephemeral clients.
#
# default: ['openid', 'profile', 'email', 'webid']
# overwritten by: EPHEMERAL_CLIENTS_ALLOWED_SCOPES - single String, \n separated values
#allowed_scopes = ['openid', 'profile', 'email', 'webid']

# The default scopes for ephemeral clients. These will always be
# added to a token for an ephemeral client, no matter which scopes
# it requested.
#
# If not set (or set to an empty list), this defaults to the full
# `allowed_scopes` list. If you want minimal grants and let the
# client request additional scopes explicitly, set it to
# `['openid']`. A non-empty list must contain `openid`, and every
# entry must also exist in `allowed_scopes`.
#
# default: same as `allowed_scopes`
# overwritten by: EPHEMERAL_CLIENTS_DEFAULT_SCOPES - single String, \n separated values
#default_scopes = ['openid', 'profile', 'email']

# The lifetime duration ephemeral clients will be kept inside
# the cache.
#
# type: duration
# default: '1h'
# overwritten by: EPHEMERAL_CLIENTS_CACHE_LIFETIME
#cache_lifetime = '1h'

# RFC 8707: when an ephemeral client document declares no `allowed_resources`,
# a requested `resource` is rejected by default. Setting this to `true` lets such
# clients request any resource indicator.
#
# CAUTION: only enable this if you know exactly what you are doing and have a good
# reason. It can lead to an easy privilege escalation, because an ephemeral client
# could then mint tokens for an arbitrary audience.
#
# default: false
# overwritten by: EPHEMERAL_CLIENTS_DANGER_ALLOW_UNVALIDATED_RESOURCE
#danger_allow_unvalidated_resource = false

# RFC 8707 resource indicators allowed when an ephemeral client document declares
# none of its own (a CIMD document you do not control cannot declare them). Keeps
# the default deny without the blunt `danger_allow_unvalidated_resource`. A document
# that declares its own resources still wins. Resolved from the live config on every
# request. Entries are matched verbatim.
#
# default: []
# overwritten by: EPHEMERAL_CLIENTS_ALLOWED_RESOURCES - single String, \n separated values
#allowed_resources = []

# A Client ID Metadata Document may advertise a grant type Rauthy does not
# implement (e.g. claude.ai lists `urn:ietf:params:oauth:grant-type:jwt-bearer`
# but never actually requests it). By default such a document is rejected.
# Enabling this strips the unsupported grant types from an ephemeral (CIMD)
# document before validation instead of rejecting it. The effective flows still
# come from `allowed_flows`, so nothing unsupported is ever enabled.
#
# This applies ONLY to ephemeral clients. Dynamic client registration (DCR) and
# admin-managed clients always keep rejecting unknown grant types.
#
# default: false
# overwritten by: EPHEMERAL_CLIENTS_IGNORE_UNKNOWN_AUTH_FLOWS
#ignore_unknown_auth_flows = false

# The maximum size in bytes of a remote ephemeral client document.
# Larger documents will be rejected during the lookup.
# Must be at least 1024.
#
# default: 65536
# overwritten by: EPHEMERAL_CLIENTS_MAX_DOCUMENT_BYTES
#max_document_bytes = 65536

# Ephemeral client URLs that resolve to a loopback, private,
# link-local or otherwise non-public address are rejected by
# default to prevent SSRF into internal services (like cloud
# metadata endpoints). Redirects are followed only to https, and the
# redirect target is subject to the same address checks.
#
# Ephemeral client lookups never use system proxies (HTTP_PROXY etc.),
# because a proxy would bypass the address checks.
#
# CAUTION: only enable this for local development, when your
# ephemeral client document is served from a private address.
#
# default: false
# overwritten by: EPHEMERAL_CLIENTS_DANGER_ALLOW_PRIVATE_ADDRESSES
#danger_allow_private_addresses = false

[events]
# The E-Mail address event notifications should be sent to.
#
# overwritten by: EVENT_EMAIL
email = 'admin@localhost'

# Matrix variables for event notifications.
# `matrix_user_id` and `matrix_room_id` are mandatory.
# Depending on your Matrix setup, additionally one of
# `matrix_access_token` or `matrix_user_password` is needed.
#
# If you log in to Matrix with User + Password, you may use
# `matrix_user_password`. If you log in via OIDC SSO (or just
# want to use a session token you can revoke), you should
# provide `matrix_access_token`.
# If both are given, the `matrix_access_token` will be preferred.
#
# If left empty, no messages will not be sent to Matrix.
# Format: `@<user_id>:<server address>`
#
# overwritten by: EVENT_MATRIX_USER_ID
#matrix_user_id = ''
# Format: `!<random string>:<server address>`
# overwritten by: EVENT_MATRIX_ROOM_ID
#matrix_room_id = ''
# overwritten by: EVENT_MATRIX_ACCESS_TOKEN
#matrix_access_token = ''
# overwritten by: EVENT_MATRIX_USER_PASSWORD
#matrix_user_password = ''
# URL of your Matrix server.
# default: https://matrix.org
# overwritten by: EVENT_MATRIX_SERVER_URL
#matrix_server_url = 'https://matrix.org'

# Optional path to a PEM Root CA certificate file for the
# Matrix client.
#
# overwritten by: EVENT_MATRIX_ROOT_CA_PATH
#matrix_root_ca_path = 'tls/root.cert.pem'

# May be set to disable the TLS validation for the Matrix
# client.
#
# default: false
# overwritten by: EVENT_MATRIX_DANGER_DISABLE_TLS_VALIDATION
#matrix_danger_disable_tls_validation = false

# The default behavior is, that Rauthy will panic at startup
# if it cannot connect to a configured Matrix server. The
# reason is that event notifications cannot be dropped silently.
#
# However, if you use a self-hosted Matrix server which uses
# Rauthy as its OIDC provider and both instances went offline,
# you will have a chicken-and-egg problem:
# - Rauthy cannot connect to Matrix and will panic
# - Your Matrix server cannot connect to Rauthy and will panic
# To solve this issue, you can temporarily set this value to
# 'true' and revert back, after the system is online again.
#
# default: false
# overwritten by: EVENT_MATRIX_ERROR_NO_PANIC
#matrix_error_no_panic = false

# The Webhook for Slack Notifications.
# If left empty, no messages will be sent to Slack.
#
# overwritten by: EVENT_SLACK_WEBHOOK
#slack_webhook = ''

# The notification level for events. Works the same way as
# a logging level. For instance: 'notice' means send out a
# notifications for all events with the notice level or higher.
# Possible values:
# - info
# - notice
# - warning
# - critical
#
# default: 'warning'
# overwritten by: EVENT_NOTIFY_LEVEL_EMAIL
notify_level_email = 'warning'
# default: 'notice'
# overwritten by: EVENT_NOTIFY_LEVEL_MATRIX
notify_level_matrix = 'notice'
# default: 'notice'
# overwritten by: EVENT_NOTIFY_LEVEL_SLACK
notify_level_slack = 'notice'

# Define the level from which on events should be persisted
# inside the database. All events with a lower level will be
# lost, if there is no active event subscriber.
# Possible values:
# - info
# - notice
# - warning
# - critical
#
# default: 'info'
# overwritten by: EVENT_PERSIST_LEVEL
#persist_level = 'info'

# Define the duration when events should be cleaned
# up from the database.
#
# type: duration
# default: '60d'
# overwritten by: EVENT_CLEANUP_THRESHOLD
#cleanup_threshold = '60d'

# Can be set to `false` to disable events being generated
# when a new token was issued. These events improve your
# auditing, but they can also be considered spam if you
# have a huge amount of users and logins.
#
# default: true
# overwritten_by: EVENT_GENERATE_TOKEN_ISSUED
#generate_token_issued = true

# The level for the generated Event after a backchannel
# logout has failed after exceeding all retries.
#
# default: critical
# overwritten by: EVENT_LEVEL_BACKCHANNEL_LOGOUT_FAILED
level_backchannel_logout_failed = 'critical'
# The level for the generated Event after a user was
# force-logged-out by an admin.
#
# default: notice
# overwritten by: EVENT_LEVEL_FORCE_LOGOUT
level_force_logout = 'notice'
# The level for the generated Event after an IP has
# been blacklisted
#
# default: warning
# overwritten by: EVENT_LEVEL_IP_BLACKLISTED
level_ip_blacklisted = 'warning'
# The level for the generated Event after an IP has
# been considered harmful, doing credential stuffing.
#
# default: warning
# overwritten by: EVENT_LEVEL_CRED_STUFF
level_cred_stuff = 'warning'
# The level for the generated Event after the JWKS has
# been rotated
#
# default: notice
# overwritten by: EVENT_LEVEL_JWKS_ROTATE
level_jwks_rotate = 'notice'
# The level for the generated Event after a login from
# a new location for a user.
#
# default: notice
# overwritten by: EVENT_LEVEL_NEW_LOGIN_LOCATION
level_new_login_location = 'notice'
# The level for the generated Event after a new user has
# been registered.
#
# default: info
# overwritten by: EVENT_LEVEL_NEW_USER
level_new_user = 'info'
# The level for the generated Event after a user has
# changed his E-Mail
#
# default: notice
# overwritten by: EVENT_LEVEL_USER_EMAIL_CHANGE
level_user_email_change = 'notice'
# The level for the generated Event after a user has
# reset its password
#
# default: notice
# overwritten by: EVENT_LEVEL_USER_PASSWORD_RESET
level_user_password_reset = 'notice'
# The level for the generated Event after a user has
# been given the 'rauthy_admin' role
#
# default: notice
# overwritten by: EVENT_LEVEL_RAUTHY_ADMIN
level_rauthy_admin = 'notice'
# The level for the generated Event after a Rauthy
# entered a healthy state (again)
#
# default: notice
# overwritten by: EVENT_LEVEL_RAUTHY_HEALTHY
level_rauthy_healthy = 'notice'
# The level for the generated Event after a Rauthy
# instance has been started
#
# default: info
# overwritten by: EVENT_LEVEL_RAUTHY_START
level_rauthy_start = 'info'
# The level for the generated Event after a Rauthy
# entered an unhealthy state
#
# default: critical
# overwritten by: EVENT_LEVEL_RAUTHY_UNHEALTHY
level_rauthy_unhealthy = 'critical'
# The level for the generated Event after a new App
# version has been found
#
# default: notice
# overwritten by: EVENT_LEVEL_RAUTHY_VERSION
level_rauthy_version = 'notice'
# The level for the generated Event after DB secrets
# have been migrated to a new key
#
# default: notice
# overwritten by: EVENT_LEVEL_SECRETS_MIGRATED
level_secrets_migrated = 'notice'
# The level for the generated Event after a user revoked
# an illegal login with the link from the notification
# E-Mail for "login from unknown location"
#
# default: warning
# overwritten by: EVENT_LEVEL_USER_LOGIN_REVOKE
level_user_login_revoke = 'warning'
# The level for the generated Event after a user gave
# consent to a client on the login page.
#
# default: notice
# overwritten by: EVENT_LEVEL_CONSENT_GRANTED
level_consent_granted = 'notice'
# The level for the generated Event after a user consent
# for a client has been revoked, either by the user
# themselves, by an admin or through an API key.
#
# default: notice
# overwritten by: EVENT_LEVEL_CONSENT_REVOKED
level_consent_revoked = 'notice'
# The level for the generated Event after a SCIM
# update task ultimately failed after exceeding
# all retries.
#
# default: critical
# overwritten by: EVENT_LEVEL_SCIM_TASK_FAILED
level_scim_task_failed = 'critical'
# The level for the generated Event after sending an
# E-Mail failed.
#
# default: critical
# overwritten by: EVENT_LEVEL_EMAIL_SEND_ERROR
level_email_send_error = 'critical'
# The level for the generated Event after Rauthy
# detected a suspicious API scanning request.
#
# default: notice
# overwritten by: EVENT_LEVEL_SUSPICIOUS_REQUEST
level_suspicious_request = 'notice'
# The level for the generated Event after a new JWT
# Token was issued.
#
# default: info
# overwritten by: EVENT_LEVEL_TOKEN_ISSUED
level_token_issued = 'info'
# The level for the generated Event after a successful
# LDAP user bind.
#
# default: info
# overwritten by: EVENT_LEVEL_LDAP_LOGIN
level_ldap_login = 'info'
# The level for the generated Event after
# a group has been created.
#
# default: info
# overwritten by: EVENT_LEVEL_GROUP_CREATED
level_group_created = 'info'
# The level for the generated Event after
# a group has been updated or renamed.
#
# default: info
# overwritten by: EVENT_LEVEL_GROUP_UPDATED
level_group_updated = 'info'
# The level for the generated Event after
# a group has been deleted.
#
# default: info
# overwritten by: EVENT_LEVEL_GROUP_DELETED
level_group_deleted = 'info'
# The level for the generated Event after
# a role has been created.
#
# default: info
# overwritten by: EVENT_LEVEL_ROLE_CREATED
level_role_created = 'info'
# The level for the generated Event after
# a role has been updated or renamed.
#
# default: info
# overwritten by: EVENT_LEVEL_ROLE_UPDATED
level_role_updated = 'info'
# The level for the generated Event after
# a role has been deleted.
#
# default: info
# overwritten by: EVENT_LEVEL_ROLE_DELETED
level_role_deleted = 'info'
# The level for the generated Event after
# a user's group memberships have changed.
#
# default: info
# overwritten by: EVENT_LEVEL_USER_GROUPS_CHANGED
level_user_groups_changed = 'info'
# The level for the generated Event after
# a user's role memberships have changed.
#
# default: info
# overwritten by: EVENT_LEVEL_USER_ROLES_CHANGED
level_user_roles_changed = 'info'
# The level for the generated Event after
# a user has been deleted.
#
# default: info
# overwritten by: EVENT_LEVEL_USER_DELETED
level_user_deleted = 'info'

# The level for the generated Event after certain
# amounts of false logins from an IP
#
# default: critical
# overwritten by: EVENT_LEVEL_FAILED_LOGINS_25
level_failed_logins_25 = 'critical'
# default: critical
# overwritten by: EVENT_LEVEL_FAILED_LOGINS_20
level_failed_logins_20 = 'critical'
# default: warning
# overwritten by: EVENT_LEVEL_FAILED_LOGINS_15
level_failed_logins_15 = 'warning'
# default: warning
# overwritten by: EVENT_LEVEL_FAILED_LOGINS_10
level_failed_logins_10 = 'warning'
# default: notice
# overwritten by: EVENT_LEVEL_FAILED_LOGINS_7
level_failed_logins_7 = 'notice'
# default: info
# overwritten by: EVENT_LEVEL_FAILED_LOGIN
level_failed_login = 'info'

# If set to 'true', it will disable the app version
# checker. This is a scheduled task that looks up the
# latest version periodically by doing a request to the
# GitHub API to check the latest release. This ignores
# any type of prerelease and will only notify for a new stable.
#
# default: false
# overwritten by: DISABLE_APP_VERSION_CHECK
#disable_app_version_check = false

[ssf]
# Enables the SSF persistence and delivery foundation.
# When disabled, emission returns early and no SSF actor or sweeper is started.
#
# default: false
# overwritten by: SSF_ENABLE
enable = false

# Enables session-established and session-presented CAEP events.
# These events are throttled to one per user every 10 seconds, but
# a busy instance will produce lots of them.
#
# default: false
# overwritten by: SSF_SESSION_EVENTS
session_events = false

# Interval between fully-acked SSF event sweeps.
# type: duration
# default: '600s'
# overwritten by: SSF_SWEEP_INTERVAL
sweep_interval = '600s'

# Interval between offline SSF retries.
# type: duration
# default: '30s'
# overwritten by: SSF_RETRY_INTERVAL
retry_interval = '30s'

[fedcm]
## CAUTION: The FedCM is highly experimental at this point!
## Do not attempt to use it in production because it is
## subject to change in the future, or it may be dropped
## completely, depending on how Googles goes on with it!
## The spec is currently a draft and under active development.

# Set to `true` to enable the experimental FedCM.
# default: false
# overwritten by: EXPERIMENTAL_FED_CM_ENABLE
#experimental_enable = false

# Session lifetime for FedCM in seconds - the session can not be
# extended beyond this time and a new login will be forced.
#
# default: 2592000
# overwritten by: SESSION_LIFETIME_FED_CM
#session_lifetime = 2592000

# Session timeout for FedCM in seconds
# When a new token / login is requested before this timeout hits
# the limit, the user will be authenticated without prompting
# for the credentials again. This is the value which can extend
# the session, until it hits its maximum lifetime set with _FED_CM.
#
# default: 259200
# overwritten by: SESSION_TIMEOUT_FED_CM
#session_timeout = 259200

[geolocation]
# If you have a configured and working Geolocation setup, you can
# define if un-resolvable IP addresses should be blocked. By default,
# if a Country cannot be found for a certain IP address, it will be
# allowed anyway. This is necessary to allow private network connections
# for instance. Only if you run a public Rauthy instance, and you will
# guaranteed always connect with a public Peer IP, you might want to
# set this to `true`.
#
# default: false
# overwritten by: GEO_BLOCK_UNKNOWN
#block_unknown = false

# If you have a WAF or CDN which injects a geoloaction header
# with the country code, provide the name here. For instance,
# in case of Cloudflare, this would be 'CF-IPCountry'.
#
# This header will only be accepted, if Rauthy runs in proxy_mode,
# and the source IP is a trusted proxy, to prevent spoofing.
#
# default: not set
# overwritten by: GEO_COUNTRY_HEADER
#country_header = 'CF-IPCountry'

# You can black- or whitelist countries, if you have a configured
# and working Geolocation, either via `country_header` or a
# Maxmind database.
#
# The `country_list_type` can be either `whitelist` or `blacklist`,
# and it will specify the behavior of the `country_list`.
# For instance, if you have `country_list_type = 'whitelist'` and
# `country_list = ['DE', 'FR']`, only access from Germany and France
# will be allowed.
#
# The `whitelist` type is a `default-deny`, while `blacklist` is
# `default-allow`.
#
# If `country_list_type` is not set at all, Geoblocking will be
# disabled.
#
# default: not set
#country_list_type = 'whitelist'
# default: not set
#country_list = []

# If you don't have a header with a country code, you can
# also provide a Maxmind account. Rauthy will then download
# the 'GeoLite2 Country' database regularly and use it for
# geolocating IPs.
#
# The GeoLite databases from Maxmind are free and published
# under the Creative Commons License. You can also provide
# an Enterprise database, which will have more accurate data.
# Check the `maxmind_db_type` below.
#
# default: not set
# overwritten by: GEO_MAXMIND_ACC_ID
#maxmind_account_id = ''
# overwritten by: GEO_MAXMIND_LICENSE
#maxmind_license_key = ''

# If `maxmind_account_id` and `maxmind_license_key`, this
# will be the directory being used for DB download and storage.
#
# default: 'data'
# overwritten by: GEO_MAXMIND_DIR
#maxmind_db_dir = 'data'

# By default, the `GeoLite2-Country` database from Maxmind is
# being used. The IP Geolocation databases are loaded fully into
# memory at startup to speedup lookups. The size therefore makes
# a big difference, not only for lookup speed, but also in terms
# of memory usage. The Country DB adds ~10MB of memory overhead,
# while the City DB is around 65MB.
#
# Possible Values (case-sensitive):
# - GeoLite2-Country
# - GeoLite2-City
#
# If you have access to paid Maxmind databases, you can add the
# db_type in a way that it resolves to a valid download link.
# The link will be created with the following template:
# `https://download.maxmind.com/geoip/databases/{maxmind_db_type}/download?suffix=tar.gz`
#
# default: 'GeoLite2-Country'
# overwritten by: GEO_MAXMIND_DB_TYPE
#maxmind_db_type = 'GeoLite2-Country'

# If you configured a `maxmind_account_id` + `maxmind_license_key`,
# you can change the time when the DB update job runs. By default,
# it runs every night at 05:00. It will check if y new version of
# the MaxMind DB is available and if so, download it.
#
# Accepts cron syntax:
# "sec min hour day_of_month month day_of_week year"
# Seconds and year are optional. Day-of-week numbers follow standard
# cron: 0 and 7 are Sunday, 1 is Monday. Names like `Mon-Fri` work too.
#
# default: "0 0 5 * * * *"
# overwritten by: GEO_MAXMIND_UPDATE_CRON
#maxmind_update_cron = "0 0 5 * * * *"

# Selects which IP geolocation database Rauthy uses.
#
# Possible Values (case-sensitive):
# - maxmind: use a Maxmind database when `maxmind_account_id` and
#   `maxmind_license_key` are configured.
# - ip2location_lite: use a free IP2Location LITE database in MMDB format.
# - ip2location: use a commercial IP2Location database in MMDB format.
#
# default: 'maxmind'
# overwritten by: GEO_DB_TYPE
#db_type = 'maxmind'

# The options below are used when `db_type` is `ip2location_lite` or
# `ip2location`.
#
# IP2Location databases in the MMDB format use the same layout as the
# Maxmind GeoLite2 databases: DB1 (country) matches GeoLite2 Country,
# and DB11 (country + city) matches GeoLite2 City. Like the Maxmind
# database, the file is loaded fully into memory. The sizes below are
# from the LITE release of 15 Dec 2026:
# - IP2Location LITE DB1 MMDB: 16,830,566 bytes (~17 MB)
# - IP2Location LITE DB11 MMDB: 91,996,012 bytes (~92 MB)
#
# By default, Rauthy downloads the database itself and keeps it updated,
# similar to the Maxmind database. The downloaded file is stored in
# `<ip2location_db_dir>/ipgeo/db.mmdb`. If `ip2location_db_path` is set,
# that local file is used instead and nothing is downloaded.
#
# If you use the free LITE database, please add the following
# attribution to your documentation or about page:
# "[Product Name] uses the IP2Location LITE database for IP geolocation"
# The commercial databases do not require this attribution.

# Path to an IP2Location database in MMDB format that you manage
# yourself. If this is set, Rauthy loads this file at startup and does
# not download or update it, so restart Rauthy after replacing it.
#
# default: not set
# overwritten by: GEO_IP2LOCATION_DB_PATH
#ip2location_db_path = 'data/IP2LOCATION-LITE-DB1.MMDB'

# Directory used for the automatic IP2Location DB download and storage,
# if `ip2location_db_path` is not set.
#
# default: 'data'
# overwritten by: GEO_IP2LOCATION_DIR
#ip2location_db_dir = 'data'

# The IP2Location database to download.
#
# Possible Values (case-sensitive):
# - with `db_type = 'ip2location_lite'`: DB1LITEMMDB, DB11LITEMMDB
# - with `db_type = 'ip2location'`: DB1MMDB, DB11MMDB
#
# default: 'DB1LITEMMDB' for `ip2location_lite`, 'DB1MMDB' for `ip2location`
# overwritten by: GEO_IP2LOCATION_DB_CODE
#ip2location_db_code = 'DB1LITEMMDB'

# Download token from your IP2Location account. You get a free token when
# you sign up at https://www.ip2location.com/register?id=lite . With a
# token, the database is downloaded with a form POST to
# `https://www.ip2location.com/download`, so the token is never part of the URL.
# A commercial database always needs a token.
#
# Without a token, the LITE databases are downloaded directly from
# https://download.ip2location.com/lite/ instead.
#
# You can set this to '$SECRETS' to read it from the secrets file.
#
# default: not set
# overwritten by: GEO_IP2LOCATION_DOWNLOAD_TOKEN
#ip2location_download_token = ''

# If the IP2Location database is downloaded automatically, this is the
# time when the update job runs. By default, it runs every night at
# 05:00. It checks if a new version is available and downloads it if so.
# The LITE databases are updated on the 1st and 15th of each month.
#
# Accepts cron syntax:
# "sec min hour day_of_month month day_of_week year"
#
# default: "0 0 5 * * * *"
# overwritten by: GEO_IP2LOCATION_UPDATE_CRON
#ip2location_update_cron = "0 0 5 * * * *"

[hashing]
# Argon2ID hashing parameters. Take a look at the documentation
# for more information:
# https://sebadob.github.io/rauthy/config/argon2.html
# M_COST must never be below 32768 in production
# overwritten by: ARGON2_M_COST
argon2_m_cost = 131072
# T_COST must never be below 1 in production
# overwritten by: ARGON2_T_COST
argon2_t_cost = 4
# P_COST must never be below 2 in production
# overwritten by: ARGON2_P_COST
argon2_p_cost = 8

# Limits the maximum amount of parallel password hashes at
# the exact same time to never exceed system memory while
# still allowing a good amount of memory for the Argon2ID
# algorithm
#
# CAUTION: You must make sure, that you have at least
# (MAX_HASH_THREADS * ARGON2_M_COST / 1024) + idle memory
# of your deployment available.
#
# default: 2
# overwritten by: MAX_HASH_THREADS
max_hash_threads = 2

# The duration when to log a warning if a request waited longer
# than this time. This is an indicator, that you have more
# concurrent logins than allowed and may need config adjustments
# if this happens more often.
#
# type: duration
# default: '1s'
# overwritten by: HASH_AWAIT_WARN_TIME
#hash_await_warn_time = '1s'

[http_client]
## In this section, you can configure the HTTP Client
## that Rauthy uses for all different kind's of tasks,
## like e.g. fetching ephemeral client information,
## remote JWKS, connecting to Upstream Auth Providers,
## or for Slack notifications.
##
## NOTE: The only exception is the Matrix Event
## Notification client, if you have this configured.
## Because of the internal structure of Matrix dependencies,
## this cannot easily re-use the global client!
##
## Rauthy creates a single Lazily Initialized instance
## with connection pooling to reduce the amount of TLS
## handshakes necessary, especially during high traffic.

# The connect timeout for new connections.
#
# type: duration
# default: '10s'
# overwritten by: HTTP_CONNECT_TIMEOUT
#connect_timeout = '10s'

# The total request timeout for all outgoing requests.
#
# type: duration
# default: '10s'
# overwritten by: HTTP_REQUEST_TIMEOUT
#request_timeout = '10s'

# Set the min TLS version for all outgoing connections.
# Allowed values: '1.3', '1.2', '1.1', '1.0'
#
# default: '1.3'
# overwritten by: HTTP_MIN_TLS
#min_tls = '1.3'

# The duration in seconds for idle connections in the pool.
# To reduce memory consumption slightly, you may reduce
# this value at the cost of needing more TLS handshakes
# and re-connecting more often.
#
# type: duration
# default: '15m'
# overwritten by: HTTP_IDLE_TIMEOUT
#idle_timeout = '15m'

# By default, the HTTP Client will enforce HTTPS and
# simply fail if an unencrypted HTTP URL is given
# anywhere.
# However, you can allow this by setting `true`.
#
# default: false
# overwritten by: HTTP_DANGER_UNENCRYPTED
#danger_unencrypted = false

# By default, the HTTP Client will enforce valid TLS
# certificates and simply fail if an invalid certificate
# is used anywhere.
# However, you can allow this by setting `true`.
#
# default: false
# overwritten by: HTTP_DANGER_INSECURE
#danger_insecure = false

# You can provide a root certificate bundle, if you
# are running servers / clients Rauthy needs to connect
# to with self-signed certificates.
# The certificates need to be in PEM format.
#
# overwritten by: HTTP_CUST_ROOT_CA_BUNDLE
#root_ca_bundle = """
#-----BEGIN CERTIFICATE-----
#...
#-----END CERTIFICATE-----
#-----BEGIN CERTIFICATE-----
#....
#-----END CERTIFICATE-----
#"""

[i18n]
# Can be set to filter the languages to show in the UI. If not
# set, all available i18n translations will be shown in the
# language selector.
# To show only specific ones, provide them here as a
# space-separated value.
#
# Languages for all user-facing pages.
# Available Options: en cs de es fr it ja ko nb nl pl pt ru uk zhhans
# overwritten by: FILTER_LANG_COMMON
filter_lang_common = [
  'en', 'cs', 'de', 'es', 'fr', 'it', 'ja', 'ko', 'nb', 'nl', 'pl', 'pt', 'ru', 'uk', 'zhhans',
]
# Languages for the Admin UI.
# Available Options: en cs de es fr it ja ko nb nl pl pt ru uk zhhans
# overwritten by: FILTER_LANG_ADMIN
filter_lang_admin = [
  'en', 'cs', 'de', 'es', 'fr', 'it', 'ja', 'ko', 'nb', 'nl', 'pt', 'ru', 'uk', 'zhhans',
]

[id_jag]
#[[id_jag.audiences]]
# A Resource Authorization Server that the token exchange may
# issue an ID-JAG for, with `requested_token_type`
# `urn:ietf:params:oauth:token-type:id-jag`. Without an entry,
# no ID-JAG is ever issued.
#
# NOTE: This is an array value, and you can specify it multiple
# times for different audiences. Each `audience` may only exist
# once.
#
# The issuer of the Resource Authorization Server, matched
# verbatim against the requested `audience`.
#audience = 'https://as.example.com/'
# The clients that may request an ID-JAG for this `audience`.
# They also need the `token_exchange` flow. The ID-JAG carries
# the Rauthy `client_id`, so the client must be registered under
# the same id at the Resource Authorization Server.
#clients = ['mcp-client']
# The resources that may be requested. Empty rejects any
# `resource`.
#resources = ['https://mcp.example.com/mcp']
# The scopes that may be requested, with the meaning of the
# Resource Authorization Server. Empty rejects any `scope`.
#scopes = ['chat.read']
# The signing algorithm of the ID-JAG. RS256 is the only one
# every Resource Authorization Server must support.
# Possible values: RS256, RS384, RS512, EdDSA, Ed25519, ML-DSA-44,
# ML-DSA-65. The ML-DSA values need `access.pqc_signatures_enabled`.
# default: 'RS256'
#alg = 'RS256'

[lifetimes]
# How far before the linked `access_token`'s `exp` the `refresh_token`
# becomes valid. This is the rule for clients that refresh a fixed time
# before expiry, and 150 s accepts the common JS clients that refresh
# 120 s early. Below an `access_token_lifetime` of 500 s this is the
# rule that wins, and below 150 s the `nbf` ends up before the token's
# own `iat`, which makes the `refresh_token` valid at issuance.
#
# type: duration
# default: '150s'
# overwritten by: REFRESH_NBF_SKEW_DURATION
#refresh_nbf_skew_duration = '150s'

# How much of the linked `access_token`'s lifetime must have passed,
# counted from its `iat`, before the `refresh_token` becomes valid.
# This is the rule for clients that refresh at a fraction of the
# window, like the Angular OAuth client at 75 %. It is the one that
# wins from a client's `access_token_lifetime` of 500 s on, and it has
# to stay above 0: an `nbf` at the token's own `iat` would make the
# `refresh_token` valid at issuance and drop the early usage detection
# completely.
#
# default: 70
# overwritten by: REFRESH_NBF_SKEW_PERCENT
#refresh_nbf_skew_percent = 70

# Set the grace time duration for how long in seconds the refresh
# token should still be valid after usage. Keep this value small,
# but do not set it to 0 with an HA deployment to not get issues with
# small HA cache latencies.
#
# Caching is done on the endpoint itself, but grace time of 0 will only
# be acceptable for a single instance of rauthy.
#
# type: duration
# default: '5s'
# overwritten by: REFRESH_TOKEN_GRACE_TIME
#refresh_token_grace_time = '5s'

# Global default lifetime for refresh tokens.
#
# type: duration
# default: '2d'
# overwritten by: REFRESH_TOKEN_LIFETIME
#refresh_token_lifetime = '2d'

# Session lifetime duration - the session cannot be extended
# beyond this time and a new login will be forced. This is the
# session for the authorization code flow.
#
# type: duration
# default: '10h'
# overwritten by: SESSION_LIFETIME
#session_lifetime = '10h'

# If 'true', a 2FA / MFA check will be done with each automatic
# token generation, even with an active session, which kind of
# makes the session useless with Webauthn enabled, but provides
# maximum amount of security. If 'false', the user will not get
# an MFA prompt with an active session at the authorization endpoint.
#
# default: false
# overwritten by: SESSION_RENEW_MFA
#session_renew_mfa = false

# Session timeout duration. When a new token / login is requested
# before this timeout hits the limit, the user will be authenticated
# without prompting for the credentials again.
#
# This is the duration that can extend an expiring session until
# it hits its maximum lifetime set with session_lifetime.
#
# type: duration
# default: '90m'
# overwritten by: SESSION_TIMEOUT
#session_timeout = '90m'

# Lifetime for password reset magic links.
#
# type: duration
# default: '30m'
# overwritten by: ML_LT_PWD_RESET
#magic_link_pwd_reset = '30m'

# Lifetime for the first password magic link for setting the
# initial password.
#
# type: duration
# default: '3d'
# overwritten by: ML_LT_PWD_FIRST
#magic_link_pwd_first = '3d'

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
#jwk_autorotate_cron = '0 30 3 1 * * *'

[ldap]
# Enables a minimal, read-only LDAPS server for clients that can
# only log in via an LDAP bind, like the Jellyfin LDAP plugin.
# Only implicit TLS (LDAPS) is supported, no StartTLS.
# See the book chapter "LDAP" for the directory layout.
#
# default: false
# overwritten by: LDAP_ENABLE
#enable = false

# The address the LDAPS server listens on.
#
# default: '0.0.0.0'
# overwritten by: LDAP_LISTEN_ADDRESS
#listen_address = '0.0.0.0'

# The port the LDAPS server listens on.
#
# default: 6360
# overwritten by: LDAP_PORT
#port = 6360

# The base DN of the directory. Each client gets its own subtree
# below it at `cn=<client_id>,ou=clients,<base_dn>`.
#
# default: 'dc=rauthy,dc=local'
# overwritten by: LDAP_BASE_DN
#base_dn = 'dc=rauthy,dc=local'

# TLS certificate and key for the LDAPS server, in PEM format.
# Both must be set together. If not set, the `[tls]` certificate
# is used. Set them when Rauthy itself runs plain HTTP behind a
# reverse proxy that does not terminate TLS for LDAP as well.
# They are hot-reloaded like the `[tls]` certificate and use
# `tls.poll_watch_interval` as well.
#
# overwritten by: LDAP_TLS_CERT, LDAP_TLS_KEY
#cert_path = 'tls/ldap.crt'
#key_path = 'tls/ldap.key'

# Serves plain LDAP without TLS instead of LDAPS, for a reverse
# proxy that terminates TLS and forwards the raw TCP stream. As a
# safeguard, this requires `server.proxy_mode = true`. Rauthy
# then sees the proxy's IP for every LDAP connection, so the
# per-IP brute-force protection applies to the proxy as a whole.
# Never expose the plain LDAP port to anything but the proxy.
#
# default: false
# overwritten by: LDAP_PLAIN_TEXT
#plain_text = false

# Disables the per-IP brute-force protection for LDAP user binds:
# no credential stuffing detection, no per-IP failed login counter
# and no IP blacklisting because of failed user binds. Apps like
# Jellyfin send the binds of all users from a single IP, so a few
# failed logins from different users would otherwise block the
# app's IP for everyone. The per-user failed login counter and its
# login delays still apply, and an already blacklisted IP is still
# refused. Service binds keep the per-IP protection.
# CAUTION: a client connecting directly to the LDAPS port can then
# try passwords across many users without an IP limit. Only enable
# it when the LDAPS port is reachable for your apps only.
#
# default: false
# overwritten by: LDAP_DISABLE_IP_BRUTE_FORCE_PROTECTION
#disable_ip_brute_force_protection = false

# The maximum number of open LDAP connections. Further ones wait
# until a connection is closed.
#
# default: 1000
# overwritten by: LDAP_MAX_CONNECTIONS
#max_connections = 1000

[logging]
# This is the log level for stdout logs
# Accepts: error, warn, info, debug, trace
#
# default: 'info'
# overwritten by: LOG_LEVEL
#level = 'info'

# The log level for the `Hiqlite` persistence layer.
# At the time of writing, only the cache will use `hiqlite`
#
# default: info
# overwritten by: LOG_LEVEL_DATABASE
#level_database = 'info'

# This is a special config which allows the configuration of
# customized access logs. These logs will be logged with each
# request in addition to the normal LOG_LEVEL logs.
# The following values are valid:
# - `debug`
#   CAUTION: The Debug setting logs every information available
#   to the middleware which includes SENSITIVE HEADERS
#   DO NOT use the Debug level in a working production environment!
# - `verbose`
#   Verbose logging without headers - generates huge outputs
# - `basic`
#   Logs access to all endpoints apart from the Frontend ones which
#   all js, css, ...
# - `modifying`
#   Logs only requests to modifying endpoints and skips all GET
# - `off`
#
# default: 'modifying'
# overwritten by: LOG_LEVEL_ACCESS
level_access = 'modifying'

# If you want Rauthy to log into a file instead of stdout, set the
# path to that log file here. The file is rolled over every day into
# `<file_name>.<YYYY-MM-DD>` files and stdout will get no logs at all,
# including the ASCII banner.
# The parent directory is created if it does not exist.
#
# default: None - logs go to stdout
# overwritten by: LOG_FILE
#log_file = './rauthy.log'

# When the rolling log file cleanup task runs.
# Accepts cron syntax:
# "sec min hour day_of_month month day_of_week year"
# Seconds and year are optional. Day-of-week numbers follow standard
# cron: 0 and 7 are Sunday, 1 is Monday. Names like `Mon-Fri` work too.
#
# default: "0 0 3 * * * *" - every day at 03:00
# overwritten by: LOG_FILE_CLEANUP
#log_file_cleanup = "0 0 3 * * * *"

# How long rolling log files are kept before the cleanup task deletes
# them. Accepts Durations like '60s', '10h', '7d', ...
# '0' disables the cleanup task entirely, including compression.
#
# default: 30d
# overwritten by: LOG_FILE_KEEP_FOR
#log_file_keep_for = '30d'

# Rolling log files older than this Duration are compressed into a
# `.gz` file before the cleanup deletes them, for instance '3d'.
# Needs `log_file` to be set.
#
# default: None - log files are never compressed
# overwritten by: LOG_FILE_ARCHIVE_AFTER
#log_file_archive_after = '3d'

# You can change the log output format to JSON, if you set:
# `log_fmt=json`.
# Keep in mind, that some logs will include escaped values,
# for instance when `Text` already logs a JSON in debug level.
# Some other logs like an Event for instance will be formatted
# as Text anyway. If you need to auto-parse events, please consider
# using an API token and listen to them actively.
#
# default: text
# overwritten by: LOG_FMT
#log_fmt = 'text'

[matrix]
# Enables specific compatibility support for Matrix MSC3861 (Matrix 2.0 native OIDC).
# This enables hierarchical scope matching (e.g. 'device' matches 'device:ID').
# Note: Dynamic Client Registration (DCR) should be enabled for full support.
#
# default: false
# overwritten by: MATRIX_SUPPORT_ENABLE
#msc3861_enable = false

[metrics]
# A bearer token that authorizes `/metrics` scrapes. A scrape can also
# authenticate with the Basic Auth credentials from `basic_auth` below, or
# with an admin session or an API key with `Events` read rights. When
# unset, Rauthy generates a random token at startup and logs it. Set it to
# `$SECRETS` to read the value from the secrets file.
#
# default: generated
# overwritten by: METRICS_BEARER_TOKEN
#bearer_token = '$SECRETS'

# Basic Auth credentials for `/metrics` scrapes in the form of
# `<username>:<password>`, handy for debugging the endpoint in the browser.
# Rauthy stores it base64 encoded and compares it as-is on every scrape,
# without hashing, since metrics are not sensitive data and a scrape must
# stay fast. Set it to `$SECRETS` to read the value from the secrets file.
#
# default: unset
# overwritten by: METRICS_BASIC_AUTH
#basic_auth = 'admin:123SuperSafe'

[mfa]
# If 'true', MFA for an account must be enabled to access the
# rauthy admin UI.
#
# default: true
# overwritten by: ADMIN_FORCE_MFA
admin_force_mfa = true

# If 'true', users with both WebAuthn passkeys and OTP configured
# will see a selection screen where they can choose their preferred
# MFA method. If 'false', the original behavior is used where
# WebAuthn is forced and OTP is only shown if no WebAuthn exists.
#
# For admin users this option has no effect if 'admin_passkey_only =
# true'.
#
# default: false
# overwritten by: OPTIONAL_SELECT_MFA
#optional_select_mfa = false

# If 'true', forces the WebAuthn-first policy for admin users.
# This means admins with both WebAuthn and OTP configured will be
# forced to use WebAuthn and won't see the selection screen, even if
# 'optional_select_mfa = true'.  This provides additional security for
# the admin interface.
#
# default: true
# overwritten by: ADMIN_PASSKEY_ONLY
#admin_passkey_only = true

[otp]
# Enable E-Mail or HMAC-based One Time Passwords as 2FA.
#
# CAUTION: Passkeys are much safer than OTP. Only enable
# OTP if you really need / want to.
#
# If this is `true`, at least one of `otp.email.enable` and
# `otp.time.enable` must be `true` as well.
#
# default: 'false'
# overwritten by: OTP_ENABLE
enable = false

# The length of the generated one-time passwords.
# Must be 6 - 8 digits.
#
# default: 6
# overwritten by: OTP_LENGTH
#length = 6

# The lifetime for OTP requests. Within this time, an OTP
# request must have been validated.
#
# default: '5m'
# overwritten by: OTP_EXP
#exp = '5m'

# Default digest algorithm's length, HMAC using SHA-X.
# SHA-1 is forbidden.
#
# CAUTION: Changing this value or `otp.length` invalidates
# all existing TOTPs, because the authenticator apps of the
# users still generate codes with the old values. They must
# all be registered again.
#
# Possible values: 256, 384, 512
# default: 512
# overwritten by: OTP_DIGEST_LEN_DEFAULT
#digest_len_default = 512

# The expiration duration when an MFA cookie set via OTP
# must be revalidated.
#
# While such a cookie exists and is valid, a user may not
# need to provide a password on a new login on this known
# device, only a new OTP.
#
# You can disable this feature by setting the value to 0.
#
# type: duration
# default: '30d'
# overwritten by: OTP_RENEW_EXP
renew_exp = '30d'

[otp.email]
# Whether users can register OTPs via E-Mail.
# This value is ignored if `otp.enable` is set to `false`.
# Existing ones stay valid if you disable it later on.
#
# default: 'true'
# overwritten by: OTP_EMAIL_ENABLE
enable = true

[otp.time]
# Whether users can register time-based OTPs (TOTP, RFC 6238)
# with an authenticator app. This value is ignored if
# `otp.enable` is set to `false`. The name shown in the app
# is `webauthn.rp_name`.
#
# The app must support HMAC-SHA2 with the length set in
# `otp.digest_len_default`. Some apps only support SHA-1 and
# generate wrong codes. This is noticed at registration,
# because a TOTP must be confirmed with a valid code.
#
# If you disable it later on, no new TOTPs can be registered,
# but the existing ones stay valid. This way, no account
# silently loses its second factor.
#
# default: 'false'
# overwritten by: OTP_TIME_ENABLE
enable = false

[pam]
# The length of newly generated PAM remote passwords via the
# account dashboard. The default is fine as long as you can copy
# & paste them. You may want to reduce the length here if you e.g.
# occasionally generate them on mobile and need to type them
# manually into some terminal.
#
# default: 24
# overwritten by: PAM_REMOTE_PASSWORD_LEN
#remote_password_len = 24

# The TTL for newly generated PAM remote passwords.
# The default gives you plenty of time to open a few sessions in
# some terminals and maybe switch to `root` on some remote machines,
# while still expiring quick enough to be secure.
#
# type: duration
# default: '2m'
# overwritten by: PAM_REMOTE_PASSWORD_TTL
#remote_password_ttl = '2m'

[pam.authorized_keys]

# If set to `true`, a user with a linked PAM user can upload
# public SSH keys via the account dashboard. This is disabled
# by default, because the auto-expiring PAM user passwords are
# the safer option.
#
# default: true
# overwritten by: PAM_SSH_AUTHORIZED_KEYS_ENABLE
#authorized_keys_enable = true

# By default, even though these are "public" keys, the endpoint
# to retrieve them quires authentication. This will be a `basic"
# `Authentication` header in the form of `host_id:host_secret` of
# any valid PAM host configured on Rauthy.
# If you set it to `false`, the endpoint will be publicly available.
# This is fine in the sense that you cannot leak any keys (they are
# public keys anyway), but the endpoint could be abused for username
# enumeration. Depending on the `include_comments` settings below,
# you might even leak some more information that is not strictly
# sensitive, but could be abused in some other way.
#
# default: true
# overwritten by: PAM_SSH_AUTH_REQUIRED
#auth_required = true

# By default, SSH keys that have expired because of
# `forced_key_expiry` below will be added to an internal
# blacklist. This blacklist will be checked upon key add to
# make sure keys were actually rotated and that not an old key
# is added again.
#
# default: true
# overwritten by: PAM_SSH_BLACKLIST_SSH_KEYS
#blacklist_used_keys = true

# Configure the days after which blacklisted SSH keys will be
# cleaned up.
#
# type: duration
# default: '2y'
# overwritten by: PAM_SSH_BLACKLIST_CLEANUP_THRESHOLD
#blacklist_cleanup_threshold = '2y'

# You can include comments in the public response for the
# `authorized_keys` for each user. This can be helpful for
# debugging, but should generally be disabled to not
# disclose any possibly somewhat "internal" information.
#
# default: true
# overwritten by: PAM_SSH_INCLUDE_COMMENTS
#include_comments = true

# You can enforce an SSH key expiry. After this time, users
# must generate new keys. This enforces a key rotation with
# is usually overlooked especially for SSH keys. Set to `0`
# to disable the forced expiry.
#
# type: duration
# default: '1y'
# overwritten by: PAM_SSH_KEY_EXP
#forced_key_expiry = '1y'

[pow]
# The difficulty for a Proof-of-Work (PoW).
# The default is 20, which is reasonable for modern processors.
# This is currently only used for the user registration via UI.
# The value must be between 10 and 99.
#
# default: 19
# overwritten by: POW_DIFFICULTY
#difficulty = 19

# The expiration duration for a PoW.
#
# type: duration
# default: '30s'
# overwritten by: POW_EXP
#exp = '30s'

[scim]
# If set to `true`, already possibly synced groups / users on a
# SCIM server may be deleted if either sync if disabled further
# down the road.
# Depending on your clients specifically, deleting a group / user
# can have a major impact, like e.g. maybe the user had important
# data inside that application that would be deleted automatically
# as well. Depending on your use case, you may want to handle
# deletions manually.
#
# If set to false, only the `externalId` field would be removed
# for the targeted resources, but they would not be fully deleted.
# This will basically unlink the resource from Rauthy, leaving it
# behind independent.
#
# default: false
# overwritten by: SCIM_SYNC_DELETE_GROUPS
sync_delete_groups = false
# overwritten by: SCIM_SYNC_DELETE_USERS
sync_delete_users = false

# The maximum amount of retries made for a failed SCIM task.
# Failed tasks will be retried every 60 - 90 seconds from all
# cluster nodes. The timeout between retries is randomized to
# avoid overloading clients. It will be executed on each cluster
# member to increase the chance of a update in case of network
# segmentations.
#
# default: 100
# overwritten by: SCIM_RETRY_COUNT
#retry_count = 100

[server]
# The server address to listen on. Can bind to a specific IP.
# When LISTEN_SCHEME is set to use UNIX sockets, this specifies
# the path to listen on.
#
# default: '0.0.0.0'
# overwritten by: LISTEN_ADDRESS
listen_address = '0.0.0.0'

# The listen ports for HTTP / HTTPS, depending on the activated
# 'LISTEN_SCHEME'
#
# default: 8080
# overwritten by: LISTEN_PORT_HTTP
port_http = 8080
# default: 8443
# overwritten by: LISTEN_PORT_HTTPS
port_https = 8443

# The scheme to use locally, valid values:
# http | https | http_https | unix_http | unix_https
# For more details about the UNIX domain socket, check out its
# documentation page.
#
# default: http_https
# overwritten by: LISTEN_SCHEME
scheme = 'http_https'

# Permissions for the UNIX domain socket, only used when 'scheme' is
# 'unix_http' or 'unix_https'. Valid values:
# owner | owner_group | public
# Sets the mode of the socket file and its parent directory. The default
# keeps the socket reachable for everyone, while locking write permission
# on the parent directory to its owner, so no other process can replace
# the socket. Check out the UNIX domain socket documentation page for
# details.
#
# default: public
# overwritten by: UDS_PERMISSIONS
#uds_permissions = 'public'

# The Public URL of the whole deployment
# The LISTEN_SCHEME + PUB_URL must match the HTTP ORIGIN HEADER
# later on, which is especially important when running Rauthy
# behind a reverse proxy. In case of a non-standard port (80/443),
# you need to add the port to the PUB_URL
#
# default: not set - mandatory
# overwritten by: PUB_URL
pub_url = 'localhost:8080'

# Limits the amount of HTTP worker threads. This value
# heavily impacts memory usage, even in idle. The default
# values are:
# - less than 4 CPU cores -> 1
# - 4+ cores -> max(2, cores - MAX_HASH_THREADS - reserve)
#   where `reserve` is 2 when `HIQLITE=true` and 1 otherwise.
#
# CAUTION: If you run your instance on a big underlying host,
# you almost always want to manually set an appropriate
# value. Rauthy can only see all available cores and not any
# possibly set container limits. This means if it runs inside
# a container on something like a 96 core host, Rauthy will
# by default spawn very many threads.
#
# overwritten by: HTTP_WORKERS
#http_workers = 1

# When rauthy is running behind a reverse proxy, set to true
#
# default: false
# overwritten by: PROXY_MODE
proxy_mode = false

# A list of trusted proxy CIDRs. When `proxy_mode = true`
# these are mandatory to be able to extract the real client
# IP properly and safely to prevent IP header spoofing. All
# requests with a different source will be blocked.
#
# default: []
# overwritten by: TRUSTED_PROXIES - single String, \n separated values
#trusted_proxies = ['192.168.0.0/24']

# To bring support for applications using deep-linking, you
# can set custom URL schemes to be accepted when present in
# the `Origin` header. For instance, a Tauri app would set
# `tauri://` instead of `https://`.
#
# Provide the value as a space separated list of Strings,
# like for instance: ["tauri", "myapp"]
#
# default: []
# overwritten by: ADDITIONAL_ALLOWED_ORIGIN_SCHEMES - single String, \n separated values
#additional_allowed_origin_schemes = ['tauri', 'myapp']

# Can be set to `true` to enable the Swagger UI.
# This will consume ~13mb of additional memory.
#
# default: false
# overwritten by: SWAGGER_UI_ENABLE
swagger_ui_enable = false

# Can be set to `true` to make the Swagger UI publicly
# available. By default, you can only access it with a
# valid `rauthy_admin` session.
#
# default: false
# overwritten by: SWAGGER_UI_PUBLIC
#swagger_ui_public = false

# The interval in which keep-alives should be sent to SSE
# clients. Depending on your network setup, proxy timeouts,
# ..., you may adjust this value to fit your needs.
#
# type: duration
# default: '30s'
# overwritten by: SSE_KEEP_ALIVE
#see_keep_alive = '30s'

# Dynamic server side pagination threshold
# If the total users count exceeds this value, Rauthy will dynamically
# change search and pagination for users in the Admin UI from client
# side to server side to not have a degradation in performance.
#
# default: 1000
# overwritten by: SSP_THRESHOLD
#ssp_threshold = 1000

# An optional label for this Rauthy instance.
# If set, it will be displayed in the Admin UI in the bottom left
# corner next to the version number.  This can be useful when you have
# multiple Rauthy instances (e.g. staging, production, or in a HA
# cluster) to quickly identify which one you are currently working
# with.
#
# default: not set
# overwritten by: INSTANCE_LABEL
#instance_label = 'Production'

[suspicious_requests]
# The "catch all" route handler on `/` will compare the request
# path against a hardcoded list of common scan targets from bots
# and attackers. If the path matches any of these targets, the
# IP will be blacklisted preemptively for the set time in minutes.
# You can disable it by setting it to `0`.
#
# type: duration
# default: '1d'
# overwritten by: SUSPICIOUS_REQUESTS_BLACKLIST
#blacklist = '1d'

# Will emit a log with level of warning if a request to `/` has
# been made that has not been caught by any of the usual routes
# and handlers. Apart from a request to just `/` which will end
# in a redirect to `/auth/v1`, all additional path's will be
# logged. This can help to improve the internal suspicious
# blocklist in the future.
#
# default: false
# overwritten by: SUSPICIOUS_REQUESTS_LOG
#log = false

# CIDR ranges exempt from suspicious request checks and preemptive blacklisting.
# If empty, no peers are exempted.
#
# default: []
# overwritten by: SUSPICIOUS_REQUESTS_CIDR_ALLOWLIST - single String, \n separated values
#cidr_allowlist = []

[sponsor]
# Rauthy will send en E-Mail to the Rauthy admin, and to possibly
# configured event notification targets, once a year. This message
# kindly asks for sponsoring the project. As said, it will only be
# sent once a year in the time between 6th and 28th of december. It
# will send it to the configured `rauthy_admin_email` and possibly
# existing `contacts` on the `rauthy` client. In addition, it will
# create an event notification to Slack / Matrix, if it exists.
# If none of that is true, it will instead send a mail to the max
# 5 oldest `rauthy_admin` role accounts in the database.
#
# It will never annoy you or keep on asking. It's one notification
# once a year, in the same way as KDE does it as well. This message
# will never reach any normal user or group admin.
#
# If you do not want to support the project, or you already do,
# you can disable this setting.
#
# default: false
# overwritten by: SPONSOR_EMAIL_REMINDER_DISABLE
#email_reminder_disable = false

[[templates]]
# You can overwrite some default email templating values.
# If you want to modify the basic templates themselves, this is
# only possible with a custom build from source. The content
# however can mostly be set here.
# If the below values are not set, the default will be taken.
#
# NOTE: This is an array value, and you can specify it multiple
# times for different `lang` / `typ` combinations.

# one of: en cs de es fr it ja ko nb nl pl pt ru uk zh_hans
#lang = 'en'

# pme of: password_new, password_reset
#typ = 'password_new'

#subject = 'New Password'
#header = 'New password for'

# Note: This value will be empty for `password_new` and `password_reset`.
# You can set custom content that you wish to add to your emails though.
# For `email_registered_already`, it will have a default text.
#text = """Someone tried to register a new account with your E-Mail address
#while an account exists already. If that was you, and it was a mistake, you
#can ignore this message. However, if you forgot your password, you can use
#the link belopw to reset it.
#If it was not you trying to register the new account - no need to worry.
#Your account has not been compromised and no data was leaked."""

#click_link = 'Click the link below to get forwarded to the password form.'
#validity = 'This link is only valid for a short period of time for security reasons.'
#expires = 'Link expires:'
#footer = ''

# The text shown on the button of the E-Mail, e.g. to set a new
# password. Exists only for: password_new, password_reset
# default: language specific, e.g. 'Set Password'
#button = 'Set Password'

# A second button to request a new password or registration link.
# Exists only for password reset E-Mails for initialized accounts
# or `email_registered_already`
#button_text_request_new = 'Request New Link'

[tls]
## UI + API TLS

# Overwrite the path to the TLS certificate file in PEM
# format for rauthy
#
#default: 'tls/tls.crt'
# overwritten by: TLS_CERT
cert_path = 'tls/cert-chain.pem'

# Overwrite the path to the TLS private key file in PEM
# format for rauthy. If the path / filename ends with '.der',
# rauthy will parse it as DER, otherwise as PEM.
#
# default: 'tls/tls.key'
# overwritten by: TLS_KEY
key_path = 'tls/key.pem'

# If set to `true`, Rauthy will generate self-signed TLS certs and copy
# them into `tls/self_signed_cert.pem` and `tls/self_signed_key.pem`.
# It will also IGNORE any `cert_path` / `key_path`.
#
# CAUTION: If set to `true`, it will delete existing files:
# - `tls/self_signed_cert.pem`
# - `tls/self_signed_key.pem`
#
# This should only be used for testing and never in production!
#
# default: false
# overwritten by: TLS_GENERATE_SELF_SIGNED
#generate_self_signed = false

# You can change from the `inotify` watcher for TLS hot-reloading
# to a poll-based one. Usually, you never want this. However, when you
# store your certs on e.g. an NFS backend, where the kernel cannot send
# file change events, you want to switch to the poll watcher. If you
# provide any duration here, it will be used as the interval for the
# watcher. For TLS reloading, you usually want a higher value. They
# usually don't need to be instant.
#
# type: duration
# default value: not set
# overwritten by: TLS_POLL_WATCH_INTERVAL
#poll_watch_interval = '5m'

[tos]

# The timeout in seconds for a user to accept update ToS during the
# login flow.
# The initial lifetime of an AuthCode after a successful authentication
# will be extended by the `accept_timeout`. This gives the user a bit
# more time to read through updates ToS and avoids an AuthCode expiry
# if it takes a bit longer. This is mainly a UX improvement. After the
# ToS have been accepted, the original AuthCode will be re-saved with
# the actual lifetime to not weaken the security in these cases.
#
# CAUTION: Even though you can extend the lifetime on Rauthys side, you
# can run into issues with logins on the client side. For legal reasons,
# accepting updated ToS must happen after a successful login but before
# providing any access. Login flows are not only time-limited on Rauthys
# side, but most often also on the client side. This means if it takes
# too long to read and accept update ToS, the user may run into an auth
# error and do the login again.
#
# type: duration
# default: '15m'
# overwritten by: TOS_ACCEPT_TIMEOUT
#accept_timeout = '15m'

[user_delete]
# You can enable user self-deletion via the Account Dashboard.
# It is disabled by default, because especially if you use things like
# SCIM, the deletion of a user might trigger a series of events which
# will delete other important data as well, that might be linked to a
# user account, and you want to clean up manually before a user is being
# fully deleted.
#
# default: false
# overwritten by: USER_ENABLE_SELF_DELETE
#enable_self_delete = true

[user_pictures]
# The storage type for user pictures.
# By default, they are saved inside the Database, which is not ideal.
# If you only have a couple hundred users, this will be fine, but
# anything larger should use an S3 bucket if available. For single
# instance deployments, file storage to local disk is available
# as well, but this must not be used with multi replica / HA
# deployments.
# Images will be reduced in size to max 192px on the longest side.
# They most often end up between 25 - 40kB in size.
#
# Available options: db file s3 disabled
# Default: db
# overwritten by: PICTURE_STORAGE_TYPE
storage_type = 'db'

# If `storage_type = file`, the path where pictures will be saved
# can be changed with this value.
#
# default: ./pictures
# overwritten by: PICTURE_PATH
#path = './pictures'

# Access values for the S3 bucket if `PICTURE_STORAGE_TYPE=s3`.
# Not needed otherwise.
# overwritten by: PIC_S3_URL
#s3_url = 'https://s3.example.com'
# overwritten by: PIC_S3_BUCKET
#bucket = 'my_bucket'
# overwritten by: PIC_S3_REGION
#region = 'example'
# overwritten by: PIC_S3_KEY
#s3_key = 's3_key'
# overwritten by: PIC_S3_SECRET
#s3_secret = 's3_secret'
# default: true
# overwritten by: PIC_S3_PATH_STYLE
#s3_path_style = true

# Set the upload limit for user picture uploads in MB.
#
# default: 10
# overwritten by: PICTURE_UPLOAD_LIMIT_MB
#upload_limit_mb = 10

# By default, user pictures can only be fetched with a valid
# session, an API Key with access to Users + Read, or with a
# valid token for this user. However, depending on where and
# how you are using Rauthy for your user management, you may
# want to make user pictures available publicly without any
# authentication.
#
# User Picture URLs are "safe" in a way that you cannot guess
# a valid URL. You will need to know the User ID + the Picture
# ID. Both values are generated cryptographically secure in the
# backend during creation. The Picture ID will also change
# with every new upload.
#
# default: false
# overwritten by: PICTURE_PUBLIC
#public = false

[user_registration]
# If the User Registration endpoint should be accessible by anyone.
# If not, an admin must create each new user.
#
# default: false
# overwritten by: OPEN_USER_REG
#enable = false

# Can be used when 'open_user_reg = true' to restrict the domains for
# a registration. For instance, set it to
# 'user_reg_domain_restriction = gmail.com' to allow only
# registrations with 'user@gmail.com'.
#
# overwritten by: USER_REG_DOMAIN_RESTRICTION
#domain_restriction = 'my-domain.com'

# If `open_user_reg = true`, you can blacklist certain domains on
# the open registration endpoint.
#
# default: []
# overwritten by: USER_REG_DOMAIN_BLACKLIST - single String, \n separated values
#domain_blacklist = [
#    'example.com',
#    'evil.net',
#]

# If set to `true`, any validation of the `redirect_uri` provided
# during a user registration will be disabled. Clients can use
# this feature to redirect the user back to their application
# after a successful registration, so instead of ending up in the
# user dashboard, they come back to the client app that initiated
# the registration.
#
# The given `redirect_uri` will be compared against all registered
# `client_uri`s and will throw an error, if there is no match.
# However, this check will prevent ephemeral clients from using
# this feature. Only if you need it in combination with ephemeral
# clients, you should set this option to `true`. Otherwise, it is
# advised to set the correct Client URI in the admin UI. The
# `redirect_uri` will be allowed if it starts with any registered
# `client_uri`.
#
# default: false
# overwritten by: USER_REG_OPEN_REDIRECT
#allow_open_redirect = false

# The default redirect target for a browser after a user has
# successfully reset their password via a magic link, or completed  the
# initial setup of a new account. It can be a relative path, like
# '/auth/v1/account', or a full URL to your own application.
#
# Only used when the magic link itself did not carry a 'redirect_uri',
# which can be set during a user registration, or with a password reset
# request from a client. Such a 'redirect_uri' always has priority.
#
# If this is not set, no 'Location' header will be returned, and the
# frontend redirects to the account dashboard, which keeps the current
# behavior.
#
# overwritten by: USER_REG_POST_RESET_REDIRECT_URI
#post_reset_redirect_uri = 'https://example.com'

# Reject any E-Mail address which contains a `+` in its local part,
# for the open registration and for a self-service E-Mail change.
#
# default: false
# overwritten by: USER_REG_REJECT_PLUS_SUBADDRESSING
#reject_plus_subaddressing = false

# The local parts of an E-Mail address that are blocked for the open
# registration and for a self-service E-Mail change. The match is exact
# and case-insensitive.
#
# default: [ 'abuse', 'admin', 'administrator', 'daemon', 'ftp',
#   'hostmaster', 'mailnull', 'mailer-daemon', 'noc', 'no-reply',
#   'noreply', 'null', 'operator', 'postmaster', 'proxy', 'root',
#   'security', 'support', 'uucp', 'usenet', 'webmaster', 'www'
# ]
# overwritten by: USER_REG_RESERVED_NAMES - single String, \n separated values
#reserved_names = ['ceo', 'root']

# Ask for the password in the open registration form and init the account
# right away, instead of sending out the password reset Magic Link.
#
# default: false
# overwritten by: USER_REG_DANGER_REG_ACC_INIT_IMEDIATE
#danger_reg_acc_init_immediate = false

[user_values]
# In this section, you can configure the requirements for different
# user values to adjust them to your needs. The `preferred_username`
# as a special value provide some additional options.
# The `email` is and always will be mandatory.
#
# A value of `hidden` will only hide these values for normal users
# in the account dashboard. An admin will still see all values.
#
# You can set one of the following values:
# - required
# - optional
# - hidden

# default: 'required'
#given_name = 'required'
# default: 'optional'
#family_name = 'optional'
# default: 'optional'
#birthdate = 'optional'
# default: 'optional'
#street = 'optional'
# default: 'optional'
#zip = 'optional'
# default: 'optional'
#city = 'optional'
# default: 'optional'
#country = 'optional'
# default: 'optional'
#phone = 'optional'
# default: 'optional'
#tz = 'optional'

# Controls if the value requirements should be re-validated during
# each single login. In most cases, you don't want this. It will
# trigger additional database queries during the login procedure,
# which are unnecessary in most situations.
# However, if you decide to make the requirements more strict down
# the road, or you use upstream auth providers which may not provide
# all necessary values, you might want to enable this setting.
#
# If a mismatch is found during login, it will be prevented and a
# message will be shown to the user with the information, that some
# information is missing. Only when all required values are set,
# logins will be allowed again.
#
# default: false
# overwritten_by: USER_VALUES_REVALIDATE_DURING_LOGIN
#revalidate_during_login = false

# The `name` claim in the `id_token` and in `/userinfo` is built as
# `given_name family_name`, like "Taro Yamada". Set this to `true`
# to put the family name first, like "Yamada Taro", which is the
# usual order in e.g. Japanese, Chinese or Korean.
#
# default: false
# overwritten by: USER_VALUES_NAME_ORDER_REVERSE
#name_order_reverse = false

# Seconds after a successful password reset until the reset
# page redirects the user, either to the `redirect_uri` of the
# reset request or to the account dashboard. Set to `0` to
# disable the redirect: the success message then stays visible
# with a link to continue.
#
# default: 5
# overwritten by: PASSWORD_RESET_REDIRECT_TIMEOUT
#password_reset_redirect_timeout = 5

# Deny any self-service E-Mail address change. The account dashboard
# will disable the E-Mail field. Changing the address of a user is an
# admin only action.
#
# default: false
# overwritten by: USER_VALUES_SELF_SERVICE_EMAIL_CHANGE_DENY
#self_service_email_change_deny = false

[user_values.preferred_username]

# If the `preferred_username` is not set for a given user, the
# `email` will be used as a fallback. This can happen, if it is
# not set to `required`, or if you had it optional before and
# then changed it, while the user may have not updated it yet
# according to the new policy.
#
# one of: required, optional, hidden
# default: 'optional'
# overwritten_by: PREFERRED_USERNAME
#preferred_username = 'optional'

# The `preferred_username` is an unstable claim by the OIDC RFC.
# This means it MUST NOT be trusted to be unique, be a stable
# map / uid for a user, or anything like that. It is "just
# another value" and should be treated like that.
#
# However, `preferred_username`s from Rauthy will always be
# guaranteed to be unique. You can define if these usernames
# are immutable once they are set, which is the default, or if
# users can change them freely at any time.
#
# default: true
# overwritten_by: PREFERRED_USERNAME_IMMUTABLE
#immutable = true

# Provide an array of blacklisted names.
#
# CAUTION: Provide all these names as lowercase! The value
#  submitted via API will be converted to lowercase and
#  then compared to each entry in this list.
#
# default: ['admin', 'administrator', 'root']
#blacklist = ['admin', 'administrator', 'root']

# You can define the validation regex / pattern.
#
# The `pattern_html` it will be sent to the frontend as a
# String value dynamically. It must be formatted in a way,
# that it will work as a
# [`pattern` attribute](https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Attributes/pattern)
# after the conversion. If you are unsure if it works, check
# your developer tools console. You will see an error log
# if the conversion fails.
# NOTE: These are NOT Javascript regexes!
#
# By default, the validation matches the Linux username regex,
# but you may want to increase the minimum characters for
# instance.
#
# default: '^[a-zA-Z0-9][a-zA-Z0-9-.]*[a-zA-Z0-9]$'
#regex_rust = '^[a-zA-Z0-9][a-zA-Z0-9-.]*[a-zA-Z0-9]$'
# default: '^[a-z][a-z0-9_\-]{1,61}$'
#pattern_html = '^[a-z][a-z0-9_\-]{1,61}$'

# Configure a hint that will be shown to the user on pattern
# mismatch.
#
# default: not set
#pattern_hint = 'Linux-compatible Username'

# If a user does not have a `preferred_username`, the `email`
# can be used as a fallback value for the id token.
#
# default: true
# overwritten_by: PREFERRED_USERNAME_EMAIL_FALLBACK
#email_fallback = true

[webauthn]
# The 'Relaying Party (RP) ID' - effective domain name.
#
# CAUTION: When this changes, already registered devices will
# stop working and users cannot log in anymore!
#
# default: 'localhost'
# overwritten by: RP_ID
rp_id = 'localhost'

# Url containing the effective domain name.
#
# DEV: If you want to test Webauthn via the Svelte DEV UI,
# change the port number to :5173.
#
# !!! CAUTION: Must ALWAYS include the port number !!!
#
# default: 'http://localhost:8080'
# overwritten by: RP_ORIGIN
rp_origin = 'http://localhost:8080'

# Non-critical RP Name
# Has no security properties and may be changed without issues
#
# default: 'Rauthy IAM'
# overwritten by: RP_NAME
#rp_name = 'Rauthy IAM'

# The Cache lifetime in seconds for Webauthn requests. Within
# this time, a webauthn request must have been validated.
#
# type: duration
# default: '60s'
# overwritten by: WEBAUTHN_REQ_EXP
#req_exp = '60s'

# The Cache lifetime for additional Webauthn Data like auth
# codes and so on. Should not be lower than WEBAUTHN_REQ_EXP.
# The value is in seconds
#
# type: duration
# default: '90s'
# overwritten by: WEBAUTHN_DATA_EXP
#data_exp = '90s'

# With Webauthn enabled for a user, he needs to enter username
# / password on a new system. If these credentials are verified,
# Rauthy will set an additional cookie, which will determine
# how long the user can then use only (safe) MFA passwordless
# Webauthn login with Yubikeys, apple touch id, windows hello,
# ... until he needs to verify his credentials again.
#
# Passwordless login is generally much safer than logging in
# with a password. But sometimes it is possible, that the
# Webauthn devices do not force the user to include a second
# factor, which in that case would be a single factor login
# again. That is why we should ask for the original password in
# addition once in a while to set the cookie.
#
# type: duration
# The value is in hours
# default: '90d'
# overwritten by: WEBAUTHN_RENEW_EXP
#renew_exp = '90d'

# This feature can be set to 'true' to force User verification
# during the Webauthn ceremony. UV will be true, if the user
# does not only need to verify its presence by touching the key,
# but by also providing proof that he knows (or is) some secret
# via a PIN or biometric key for instance. With UV, we have a
# true MFA scenario where UV == false (user presence only) would
# be a 2FA scenario (with password).
#
# Be careful with this option, since Android and some special
# combinations of OS + browser to not support UV yet or may have
# weird edge cases, especially Android still has issues.
#
# default: false
# overwritten by: WEBAUTHN_FORCE_UV
#force_uv = false

# Can be set to 'true' to disable password expiry for users that
# have at least one active passkey. When set to 'false', the same
# password expiry from the set policy will apply to these users
# as well. With this option active, Rauthy will ignore any password
# expiry set by the password policy for Webauthn users.
#
# default: true
# overwritten by: WEBAUTHN_NO_PASSWORD_EXPIRY
#no_password_exp = true

# The Passkey Types users can choose from when they register a
# new Passkey on the Account Dashboard or during a password reset.
#
# - `default` does not register a Resident Key. Users need to
#   enter their E-Mail before they can log in with it, but it
#   does not use one of the very limited storage slots on
#   hardware keys, which prevents bricked devices.
# - `resident_key` registers a Resident Key (discoverable
#   credential). Only these can be used with the "Passkey" button
#   on the login page without entering the E-Mail first.
#
# Separate values with a space. If only one value is given, the
# user has no choice. If both are given, the first one is
# selected by default in the UI. If only `default` is given, the
# "Passkey" button on the login page is hidden.
#
# Note: This does NOT change the type of already registered keys.
# Be careful when changing this for an existing instance in
# combination with device attestation.
#
# default: 'default resident_key'
# overwritten by: WEBAUTHN_PASSKEY_REG_TYPE
#passkey_reg_type = 'default resident_key'

# When you want to migrate an existing deployment over to enforced
# attestation, you usually have a chicken-and-egg problem: You
# have users that already use Passkeys. Device attestation only
# works during the registration ceremony. When devices are only
# ever attested with enforcement, either all users need to remove
# the passkeys, leaving all their accounts password-only, and then
# re-registert, or they would be locked out as soon as attestation
# would be enforced.
#
# To counter this, you can enable optimistic_attestation. This will
# always try to attest devices during registration and use a plain
# fallback on error. This is opt-in on purpose. It requires a bit
# more resources and memory, and it does not make any sense to
# enable it when you never plan to enforce attestation at some point.
# Just the optimistic attestation on its own does not increase the
# security. It helps you migrate users.
#
# Once enabled, you can give your users a grace-period in which
# they need to re-register their passkeys. When that is done, and
# they see the "Certified Passkey" badge in their account dashboard,
# you can then switch to enforced attestation.
#
# default: false
# overwritten by: WEBAUTHN_OPT_ATTESTATION
#optimistic_attestation = false

######################################################################
## The block below enforces passkey attestation. You can set different
## combinations of
##
## - force_passkey_cert_level
## - force_passkey_protection
## - force_passkey_attachment
##
## If any of these values are set, authenticator attestation will
## be enforced. This will immediately reject most of the software
## passkeys like in browser extensions.
##
## Note: You probably never want these setting on any public-facing
## instance, as it will allow only properly validarted Passkeys.
## That basically excludes almost all software-based keys. If you
## don't control what keys your users are using, like e.g. in an
## enterprise, you probably don't want this feature.
## Even if the examples for certification levels also mention
## software implementations, most software passkeys are not
## certified at all, and they don't send attestation data. Only
## because a device meets the needs for a specific level does not
## mean it's actually certified.
##
## For more information on the different security levels:
## https://fidoalliance.org/certification/authenticator-certification-levels/
## https://fidoalliance.org/security-certification-authenticator-security-levels/
##
## CAUTION: If you make the requirements more strict for an
## already existing deployment, you can lock accounts! If a
## user has registered keys that do not meet the new standards,
## it will be impossible to log in, and this needs manual cleanup
## from an Admin!

# Enforces FIDO passkey attestation. If not set, attestation is
# disabled. If you set a level, it is a minimum requirement. E.g.
# L1 is a boundary for the minimum, and it means L1 and above.
# The possible levels (case-sensitive) in ascending order:
#
# - FIDO_CERTIFIED
# - FIDO_CERTIFIED_L1
# - FIDO_CERTIFIED_L1plus
# - FIDO_CERTIFIED_L2
# - FIDO_CERTIFIED_L2plus
# - FIDO_CERTIFIED_L3
# - FIDO_CERTIFIED_L3plus
#
# default: not set
# overwritten by: WEBAUTHN_PK_CERT_LEVEL
#force_passkey_cert_level = 'FIDO_CERTIFIED_L1'

# Enforces the passkey protection to be included in the given
# list. Authenticators will send an array of values, so this
# is not a hard equality check. Instead, the values sent by the
# authenticator mut be a subset of the configured value. E.g.
# the authenticator sends `['hardware', 'tee']` then a
# configured value of ['hardware', 'tee', 'secure_element']
# would allow it. If, however, the authenticator sent
# `['hardware', 'remote_handle']`, it would be rejected.
#
# Possible values:
# - software
# - hardware
# - tee
# - secure_element
# - remote_handle
#
# default: not set
# value type: [String]
# overwritten by: WEBAUTHN_PK_PROT (`\n` separated values)
#force_passkey_protection = ['hardware', 'tee', 'secure_element']

# This works in the same way as `force_passkey_protection`
# above. The configured value must be a superset of the array
# of values that an authenticator might send. For instance,
# to allow only external, dedicated authenticators that must
# not use any radio technology, specify: `['external', 'wired']`
#
# Possible values:
# - internal
# - external
# - wired
# - wireless
# - nfc
# - bluetooth
# - network
# - wifi_direct
# - smart
#
# Note: `smart` stands for SmartCard. `internal` means "on
# the same physical device", while `external` requires an
# independent one.
#
# default: not set
# value type: [String]
# overwritten by: WEBAUTHN_PK_ATT (`\n` separated values)
#force_passkey_attachment = ['external', 'nfc', 'wired', 'wireless']
````
