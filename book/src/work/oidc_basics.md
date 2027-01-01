# OIDC Basics

OpenID Connect (OIDC) is a superset of OAuth 2.0. On top of OAuth, it adds the `id_token` and the
user-specific information that comes with it, such as the userinfo endpoint and standard claims.
Rauthy is the provider and your application is the client. In the usual `authorization_code` flow,
the client redirects the browser to Rauthy. Once the user signs in, Rauthy redirects the browser
back to the application with a short-lived code. The client exchanges it for an ID token that
identifies the user and an access token for API calls.

## OIDC Discovery and Endpoints

Most applications only need the issuer `https://<PUB_URL>/auth/v1/` to discover the endpoints.
Replace `<PUB_URL>` with the public hostname of your Rauthy instance, including the port if needed.
If the application asks for a discovery URL, use the one for the protocol it supports.

- **OIDC Discovery** is available at `https://<PUB_URL>/auth/v1/.well-known/openid-configuration`
  and `https://<PUB_URL>/.well-known/openid-configuration`.
- **OAuth 2.0 Authorization Server Metadata** (RFC 8414) is available at
  `https://<PUB_URL>/.well-known/oauth-authorization-server/auth/v1`,
  `https://<PUB_URL>/auth/v1/.well-known/oauth-authorization-server` and
  `https://<PUB_URL>/.well-known/oauth-authorization-server`.

To test discovery, substitute your own issuer below. The check should print `true`.

```bash
issuer='https://auth.example.com/auth/v1/'
curl -fsS "${issuer}.well-known/openid-configuration" | jq -e --arg issuer "$issuer" '
  .issuer == $issuer and .authorization_endpoint == ($issuer + "oidc/authorize") and
  .token_endpoint == ($issuer + "oidc/token")'
```

For manual configuration, append each path to `https://<PUB_URL>/auth/v1/oidc/`.

| Path           | Purpose                                      |
| -------------- | -------------------------------------------- |
| `authorize`    | Start login in the browser                   |
| `token`        | Exchange a code or another grant for tokens  |
| `userinfo`     | Fetch user claims with an access token       |
| `certs`        | Fetch public keys to verify signatures (JWKS) |
| `logout`       | End the user session                         |
| `introspect`   | Check whether a token is active              |
| `token/revoke` | Revoke a token                               |
| `device`       | Start device authorization                   |

## Confidential vs. Non-Confidential (Public) Clients

Can the part of your application that exchanges the code keep a secret? Anyone who downloads a
browser bundle, native app or CLI can extract a secret embedded in it.

| Setting | Confidential | Public |
| ------- | ------------ | ------ |
| Examples | Server-side web app, backend service, reverse proxy | SPA, mobile or desktop app, CLI |
| `client_secret` | Stored on the server | None |
| `token_endpoint_auth_method` | `client_secret_basic` or `client_secret_post` | `none` |
| PKCE | `S256` recommended | Required, prefer `S256` |
| `client_credentials`, `token_exchange`, LDAP service binds | Supported | Unavailable |

> [!TIP]
> If your application has a server-side backend that asks for a Client Secret, choose a confidential
> client. For a browser or native app without a backend to hold the secret, uncheck
> **Confidential** and keep `S256` enabled. Browser clients often need **Allowed Origins** as well.

Rauthy generates a 64-character secret for a confidential client and stores it encrypted. The client
sends it to the token and revocation endpoints using HTTP Basic (`client_secret_basic`)
or in the request body (`client_secret_post`).

## Creating a New OIDC Client

1. In the Admin UI, open **Clients** → **Add New**.
2. Choose a **Client ID**, e.g. `my-app`. You cannot change it later. Optionally set a
   **Client Name** for the login page.
3. **Confidential** is checked by default. Uncheck it for a public client.
4. In **Redirect URIs**, enter the exact callback URL from the application, e.g.
   `https://app.example.com/oidc/callback`. Rauthy supports a trailing `*` wildcard, but prefer
   exact URLs. Native apps can use RFC 8252 private-use schemes such as
   `com.example.app:/oauth2redirect` or `app.immich:///oauth-callback`.
5. Optionally add **Post Logout Redirect URIs** for the return to the application after logout.
6. Save and open the client. For a confidential client, copy the **Client Secret** under
   **Login** → **Client Credentials**. Configure the application with the issuer, Client ID and,
   if applicable, the secret. Try signing in before changing any other settings.

> [!NOTE]
> New clients are enabled with only `authorization_code` and require `S256` PKCE. Codes expire after
> 60 seconds. Access and ID tokens use `EdDSA` and expire after 1800 seconds. **Allowed Scopes**
> contains `openid`, `email`, `profile` and `groups`. Only `openid` is in **Default Scopes**.

For declarative JSON provisioning, see [Bootstrapping](../config/bootstrap.md). For decentralized
setups and Dynamic Client Registration, see [Ephemeral Clients](ephemeral_clients.md).

## Client Configuration Reference

### General

**Client Name**, **URI** and **Contact** provide information on the login page. Uncheck **Enabled**
to disable the client. **Force MFA** requires multi-factor authentication for interactive login, see
[Minimum Login Strength](#minimum-login-strength) below. **Login Group Prefix**
(`restrict_group_prefix`) restricts login to users in at least one group whose name starts with the
prefix. For example, `app:` matches both `app:users` and `app:admins`.

#### Minimum Login Strength

With **Force MFA**, you choose the minimum `acr` a login must reach. In the API and in bootstrap
files, this is `min_acr`, and `1` means that no MFA is required.

| `min_acr` | Accepted logins |
| --------- | --------------- |
| 1 | Any |
| 2 | Password + one-time code, or any passkey |
| 3 | Any passkey |
| 4 | Passkey with user verification (PIN or biometrics), or any attested hardware passkey |
| 5 | Attested hardware passkey |
| 6 | Attested hardware passkey with user verification |

From level 3 on, you can require a **Minimum attestation level** in addition, which is the FIDO
certification level of the passkey (`min_cert_level` in the API):

| `min_cert_level` | FIDO certification |
| ---------------- | ------------------ |
| 0 | None required |
| 1 | `FIDO_CERTIFIED` |
| 2 | `FIDO_CERTIFIED_L1` |
| 3 | `FIDO_CERTIFIED_L1plus` |
| 4 | `FIDO_CERTIFIED_L2` |
| 5 | `FIDO_CERTIFIED_L2plus` |
| 6 | `FIDO_CERTIFIED_L3` |
| 7 | `FIDO_CERTIFIED_L3plus` |

If an existing session is too weak, the user must log in with a stronger factor. If the account has
none, the login is rejected.

> [!IMPORTANT]
> Rauthy only knows the hardware protection and the certification of passkeys that sent an
> attestation when they were registered. Enable it with `webauthn.optimistic_attestation` or one of
> the `webauthn.force_passkey_*` options first. Passkeys registered before that must be added again.

The `rauthy` client itself never requires more than a password here, because users must be able to
reach their account to add a passkey. Use `mfa.admin_force_mfa` to protect the Admin UI.

### Login

**Authentication Flows** controls which grants the client can use. Enable only the ones it needs.

| Flow | Use |
| ---- | --- |
| `authorization_code` | Sign in through a browser and exchange the code for tokens. |
| `refresh_token` | Renew tokens without another interactive login. |
| `device_code` | Sign in on a *headless* device, e.g. a TV or CLI, by approving the login on another device. If a device supports `authorization_code`, always prefer that. |
| `client_credentials` | Authenticate a service without a user. Confidential clients only. |
| `password` | Submit the user's credentials directly. Avoid this for new clients. |
| `token_exchange` | Exchange an existing token for another. Confidential clients only. |

> [!CAUTION]
> Rauthy cannot enforce **Force MFA** for the `password` grant. Leave it disabled if you require
> MFA and use `authorization_code` instead.

For [Token Exchange](token_exchange.md), **Actor token from this client only** rejects actor tokens
issued to other clients.

**PKCE** binds the code to a random verifier created by the application. With `S256`, the client
sends a SHA-256 hash of the verifier at login and the verifier itself at the token endpoint.
`plain` sends the verifier unchanged in both requests. If you check any method, Rauthy requires a
valid challenge on every authorization code login. Public clients must enable at least one method.

Under **Origins and Redirect URIs**, distinguish where requests come from and where users return.

- **Allowed Origins** enables cross-origin browser requests (CORS). For a single-page application
  (SPA) calling Rauthy directly, enter its origin, e.g. `https://app.example.com`, without a path.
- **Redirect URIs** lists the full callback URLs for login, including the path.
- **Post Logout Redirect URIs** lists the allowed destinations after logout.

With `consent.enable = true`, **Consent** lets you choose the built-in source or a remote URL.
See [Consent sources](resource_indicators.md#consent-sources).

Under **Client Credentials**, turning **Confidential** on generates a new secret. Turning it off
removes the stored secret. Copy the **Client Secret** here or select **Generate New Secret** to
rotate it. For a gradual rollout, check **Cache Client Secret** to keep the previous secret valid
for 1–24 hours. Confirm the rotation and update the application with the new secret.

> [!WARNING]
> Never cache a leaked secret. Rotate it immediately without caching and update the application.

### Tokens

**Allowed Scopes** limits what the client can request during `authorization_code` login. Rauthy
always adds **Default Scopes** to tokens, even if the client omits them from its request.

- `openid` requests OIDC login and an ID token. Clients must always request it, since it is the only
  scope the OIDC spec requires, and Rauthy adds it to every token regardless.
- `profile` covers profile information such as the user's name.
- `email` covers the email address and its verification status.
- `groups` includes group memberships.
- `address` and `phone` cover postal address and phone information respectively.

See [Custom Scopes and Attributes](custom_scopes_attributes.md) for application-specific data.

Under **Token Lifetimes**, **Token Lifetime** sets the validity of access and ID tokens in seconds
(10–86400). **Auth Code Lifetime** sets how long the client has to redeem a single-use code
(10–300 seconds).

> [!WARNING]
> With `refresh_token` enabled, a **Token Lifetime** below 150 seconds can put the refresh token's
> `nbf` (not before) at or before issuance. Clients that refresh a fixed time before expiry can
> then refresh continuously.

Under **Token Algorithms**, choose signing algorithms for access and ID tokens separately. Keep
`EdDSA` (Ed25519) where supported. `RS256`, `RS384` and `RS512` are available for compatibility.
Only opt into `ML-DSA-44` or `ML-DSA-65` if your client can verify those signatures.
See [JSON Web Keys](jwks.md).

[Resource Indicators](resource_indicators.md) let you restrict which resources the client can
request (**Allowed Resources**) and set **Default Audiences**. **Custom Claims** adds a JSON
object to `client_credentials` tokens under `custom` by default. See
[Client Credentials Custom Claims](custom_scopes_attributes.md#client-credentials-custom-claims).

### Integrations

Set **Backchannel Logout URI** so Rauthy can notify the application when a session ends. See
[User Logout](logout.md). Enable **SCIM v2** to synchronize users and groups with the application.
See [SCIM](scim.md) for the base URI, bearer token and filtering options.

### Branding

Customize the login page theme, logo and favicon for this client. The branding of the default
`rauthy` client applies to the whole application: its theme is also used for the Account and Admin
pages, and its light theme colors style the E-Mails Rauthy sends.

## Common Setup Pitfalls

- **Token signature verification fails.** If the application cannot verify `EdDSA`, change both
  **Access Token Algorithm** and **ID Token Algorithm** to `RS256` under **Tokens**.
- **`'code_challenge' is missing`.** Once a PKCE method is checked for a client, PKCE is not
  optional: Rauthy rejects every request without a valid challenge. Enable `S256` in the
  application. Only if a confidential client lacks PKCE support, uncheck `S256` under **Login** →
  **PKCE** and leave `plain` unchecked.
- **Missing `groups` claim.** If the application does not request `groups`, add it to
  **Default Scopes** under **Tokens**.
- **No refresh token.** Enable `refresh_token` under **Login** → **Authentication Flows**.
- **Issuer mismatch.** Match the discovery document's `issuer` exactly, including `/auth/v1/`.
- **Browser CORS errors.** Add the SPA's origin, including any non-default port, to
  **Allowed Origins** under **Login**.
