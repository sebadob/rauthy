# Apple Provider

Rauthy includes a preset for Sign in with Apple. Apple works differently from other OIDC providers
in a few places, and the preset takes care of all of them:

- There is no client secret you could copy. Rauthy signs a fresh one for each login with the
  private key from your Apple developer account.
- Apple answers with a `form_post` to a dedicated Return URL instead of a redirect.
- Apple has no userinfo endpoint. The user comes from the ID token, which Rauthy validates fully:
  signature, issuer, audience, expiry and nonce.

> [!NOTE]
> Always use the `Apple` preset. The `Metadata` type can read Apple's discovery document, but it
> saves a plain custom provider, which cannot sign Apple's client secret.

## Requirements

- An Apple Developer Program membership
- A Rauthy instance that is reachable via **HTTPS on a real domain name**. Apple does not accept
  `localhost`, an IP address or plain HTTP as a Return URL.

## Apple Developer Account

All steps happen in
[Certificates, Identifiers & Profiles](https://developer.apple.com/account/resources).

1. **App ID**: Under `Identifiers`, register an `App ID` (or use an existing one) and enable the
   `Sign in with Apple` capability for it as a primary App ID. Apple groups a website with an app,
   so this is needed even if you only want the web login.
2. **Services ID**: Under `Identifiers`, register a `Services ID`. Its identifier, for instance
   `com.example.iam`, is what Rauthy uses as the client ID. Enable `Sign in with Apple` for it,
   click `Configure`, select the App ID from step 1 and add:
    - Domains and Subdomains: the domain of your Rauthy instance, for instance `iam.example.com`
    - Return URLs: the `Return URL` Rauthy shows in the provider form, for instance
      `https://iam.example.com/auth/v1/providers/form_post`
3. **Key**: Under `Keys`, create a new key, enable `Sign in with Apple` for it and select the App
   ID from step 1. Download the `.p8` file. Apple lets you download it exactly once. Note the
   `Key ID` shown next to it.
4. **Team ID**: You find it in the top right corner of the developer account, and under
   `Membership details`.

## Rauthy Provider Config

1. Log in to your Rauthy Admin UI, navigate to `Providers` and add a new provider.
2. Open the `Presets` tab and choose `Apple`. The endpoints are fixed and already filled in.
3. Fill in the values from your Apple developer account:
    - `Services ID` -> the identifier of the Services ID
    - `Team ID` -> your 10-character Team ID
    - `Key ID` -> the 10-character ID of the key
    - `Private Key (.p8)` -> load the `.p8` file, or paste its content
4. `Save`, then open the saved provider and upload a logo for the login button. Apple has
   [guidelines](https://developer.apple.com/design/human-interface-guidelines/sign-in-with-apple)
   for the logo and for the label of the button, which is the name of the provider in Rauthy:
   `Sign in with Apple` is the expected wording.
5. Decide who may log in. `Auto-Onboarding` is off by default: only users that already exist and
   are linked to Apple can log in then. Turn it on in the saved provider to create a new user with
   the first login.

The private key is stored encrypted and is write-only. It is never shown again and never returned by
the API. To replace it, enter a new key in the provider form; leaving the field empty keeps the
stored one. A new `Key ID` always needs its key.

## Good to know

- **Name**: Apple sends the name of a user only once, with the very first login. If a user was
  created without a name, it can be set in the account dashboard, or the user removes Rauthy under
  `Sign in with Apple` in the settings of the Apple Account and logs in again.
- **Hide My Email**: A user may share a private relay address instead of the real one. To be able
  to send emails to such an address, register the sender domain of your Rauthy instance for the
  private email relay service in your Apple developer account.
- **Accounts without an email**: Some managed Apple Accounts have no email address. Rauthy needs an
  email to create a user, so such an account cannot log in for the first time. A user that already
  exists keeps the stored email when Apple sends none.
- **Email changes**: A changed email address is only taken over when Apple reports it as verified.
- **Linking an existing account**: This only works when the email Apple shares is the same as the
  one of the Rauthy account. A private relay address never is.
- **Auto-Link User**: For Apple, an existing account is only linked automatically when Apple
  reports the email as verified.
- **Scopes**: Apple only supports `name` and `email`, plus `openid`.
- **Team ID and provider type**: Apple's user IDs are only valid for one Team ID. As long as users
  are linked to the provider, its Team ID and its type cannot be changed.
