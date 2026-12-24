# Apple Provider

Rauthy has a preset for Sign in with Apple. You need an Apple Developer Program membership, and
Rauthy must be reachable via HTTPS on a real domain, because Apple does not accept `localhost`.

## Apple Developer Account

Open [Certificates, Identifiers & Profiles](https://developer.apple.com/account/resources).

1. **App ID**: Register an `App ID` or use an existing one, and enable `Sign in with Apple` for it.
2. **Services ID**: Register a `Services ID`, for instance `com.example.web`. Enable `Sign in with
   Apple`, click `Configure`, select the App ID and add the domain of your Rauthy instance and the
   Return URL, for instance `https://iam.example.com/auth/v1/providers/form_post`.
3. **Key**: Create a key with `Sign in with Apple` enabled for the App ID and download the `.p8`
   file. This is only possible once.

## Rauthy Provider Config

1. In the Admin UI, navigate to `Providers`, add a new provider and choose `Presets` -> `Apple`.
2. Fill in the `Services ID`, your `Team ID`, the `Key ID` and the `.p8` key.
3. Save, open the new provider and upload a logo for the login button. Enable `Auto-Onboarding` if
   new users should be able to log in.

The key is stored encrypted and never shown again. Leave the field empty to keep the stored one. A
new `Key ID` always needs its key.

## Good to know

- Apple sends the name of a user only with the very first login.
- Users can hide their email and share a private relay address instead. To send emails to it,
  register your sender domain for the private email relay service at Apple.
- Rauthy needs an email to create a user. Existing users keep the stored one if Apple sends none.
- The Team ID and the provider type cannot be changed as long as users are linked to the provider,
  because Apple's user IDs are only valid for one team.
