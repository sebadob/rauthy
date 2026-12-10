# User Registration

By default, new users can only be added by an admin. This is safe and secure, and your database
cannot ever be spammed. However, you might want users to register themselves for whatever reason. In
that case, follow the next step.

## Open Registration

To open the registration to anyone, just set

```toml
[user_registration]
# If the User Registration endpoint should be accessible by anyone.
# If not, an admin must create each new user.
#
# default: false
# overwritten by: OPEN_USER_REG
enable = true
```

This will open the registration endpoint and make it accessible without upfront authentication.  
You will now see a new button at the page root which directs you to the registration form.

After successful registration, the user will receive an E-Mail with an activation link. Clicking on
this link will direct the user on a page, where a new password or passkey can be set. At the same
time, the account will be activated and the E-Mail will be validated as well of course.

> [!WARNING]
> You must have configured your E-Mail sending beforehand. Otherwise the registration process will
> not work.
> You need to configure the following values to be able to send out E-Mails:
>
> - SMTP_URL
> - SMTP_USERNAME
> - SMTP_PASSWORD

> [!TIP]
> When you have another client application that redirects to the registration form, you can provide
> a `redirect_uri=https%3A%2F%2Fmy.client.app`. If the value you append is registered for any
> clients as
> contact URI (not allowed redirect URIs), the registration form will redirect back to your
> application after success.

## Captcha / Proof of Work

The registration form uses a _Proof of Work (PoW)_ behind the scenes. This is basically an invisible
captcha without the user solving weird image puzzles that sometimes even humans cannot solve. It is
done with the help of a tiny crate I wrote myself as well.

This will of course not prevent real humans from registering fake accounts, but until now, I never
had issues with any bots, so it does what it should while providing a way better UX than any
traditional captcha challenge.

> [!TIP]
> If you are interested in how it works, take a look at [spow](https://github.com/sebadob/spow).

## Restricted Registration

You may want your users to register themselves, but at the same time restrict the E-Mail domains
they are using. For instance, when you deploy Rauthy at your company for all internal applications,
you may only want users to register with their work E-Mail:

```toml
[user_registration]
# Can be used when 'open_user_reg = true' to restrict the domains for
# a registration. Accepts a single String or an Array of Strings. For
# instance, set it to 'user_reg_domain_restriction = gmail.com' to allow
# only registrations with 'user@gmail.com'.
#
# overwritten by: USER_REG_DOMAIN_RESTRICTION - single String or \n separated values
domain_restriction = 'my-domain.com'
```

The restriction is not limited to the registration form itself. It applies to every address a user
can get into its own account, which means it is checked for the open registration and for a
self-service E-Mail change on the account dashboard as well, including the confirmation of the
resulting Magic Link. Administrators are not restricted by these rules: creating a user or editing
the address of one in the admin dashboard is an admin decision, and an admin can assign any address.
The same applies to the `domain_blacklist`, the `reserved_names` and the subaddressing rules below.

Both domain rules are compared against the exact domain part of the address, everything after the
last `@`, and they are case-insensitive. With `domain_restriction = 'my-domain.com'`, the address
`me@my-domain.com` is allowed, while `me@MY-DOMAIN.com` is allowed as well, and
`me@sub.my-domain.com`, `me@evil-my-domain.com` and `me@my-domain.com.evil.tld` are not. Every
entry of the restriction covers exactly one mail server, the way a `reserved_names` entry covers
exactly one mailbox.

The value accepts a single String or an Array of Strings. The registration form lists all allowed
domains comma-separated, and registrations only work with an address of one of them. With a single
domain, the form displays that fixed domain exactly as before. The env override
`USER_REG_DOMAIN_RESTRICTION` accepts newline-separated values as well.

## Domain Blacklisting

If you have opened your registration to anyone, you will get into the situation at some point, where
evil people will create accounts only for checking out your security and trying to break in, execute
XSS, and so on. These are often real people, which means any Captcha or PoW will not prevent them
from registering of course.

The best thing you can do in that case, if your deployment allows this, is Geoblocking certain
regions at your firewall / reverse proxy level. Attackers would then switch to origins in a country
you allow, but this is usually more costly for them and more hassle, so it is a good first line of
defense. At the same time, it reduces the visibility to those regions, and you might not get
targeted in the first place because bots cannot scan you from there.

When such attacks happen, there is no magic rule or setting to defend against them. This is really
individual each time and depends on a lot of things out of the scope of this documentation.

Nevertheless, Rauthy provides a small feature that might help you here: **E-Mail Domain Blacklisting
**

Let's say you can't Geoblock or you found out, that specific E-Mail providers are being used during
these attacks. If you have such a list of evil providers, you can blacklist and exclude them from
the open registration. Existing users will keep working and an Admin can still create users with
these domains. They just cannot be used for self-registration anymore.

You have the following config option:

```toml
[user_registration]
# Can be used when 'open_user_reg = true' to restrict the domains for
# a registration. Accepts a single String or an Array of Strings. For
# instance, set it to 'user_reg_domain_restriction = gmail.com' to allow
# only registrations with 'user@gmail.com'.
#
# overwritten by: USER_REG_DOMAIN_RESTRICTION - single String or \n separated values
#domain_restriction = 'my-domain.com'

# If `open_user_reg = true`, you can blacklist certain domains on
# the open registration endpoint.
#
# default: []
# overwritten by: USER_REG_DOMAIN_BLACKLIST - single String, \n separated values
domain_blacklist = [
  'example.com',
  'evil.net',
]
```

> [!NOTE]
> If you get targeted by something like fake accounts for testing your security and so on, don't
> panic.
> These attacks usually stop after 1-2 weeks most often. When attackers did not find a way in, they
> loose interest.

## Reserved Names

An E-Mail address is not only an identifier for Rauthy, it is a mailbox on your mail server, whenever
Rauthy is the login provider for a self-hosted mail setup. The person who registers
`ceo@mail.example` in Rauthy receives the Magic Link for that mailbox, which means they own it.

`reserved_names` blocks the local part of an address, exactly like the `domain_blacklist` blocks a
domain. It is checked for the open registration and for a self-service E-Mail change, including the
confirmation of the resulting Magic Link. The match is exact and case-insensitive: `postmaster`
matches `postmaster@mail.example`, `postmaster.news` does not. Administrators are not restricted.

```toml
[user_registration]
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
reserved_names = ['ceo', 'root']
```

The default is the RFC 2142 team addresses (`postmaster`, `abuse`, `webmaster`, …) plus the usual
system and daemon accounts. A custom list replaces the default, it does not extend it.

> [!WARNING]
> This list only protects mailboxes when Rauthy is the source of truth for the accounts on that mail
> server, and no local account is ever created separately. Every mailbox which exists on the mail
> server must be in this list, because Rauthy cannot block what it does not know about, and an
> address which is missing here can be claimed by the first person who registers it. A mail server
> with a catch-all domain cannot be protected by this list at all.

## Subaddressing

```toml
[user_registration]
# Reject any E-Mail address which contains a `+` in its local part,
# for the open registration and for a self-service E-Mail change.
#
# default: false
# overwritten by: USER_REG_REJECT_PLUS_SUBADDRESSING
reject_plus_subaddressing = false
```

The default of `false` only means Rauthy does not restrict the validator for the local part, which
accepts `+`. Set this to `true` when Rauthy is the login provider for a mail server: a mail server
which canonicalizes `ceo+news` into the mailbox `ceo` would make the `reserved_names` entry for
`ceo` bypassable, and the point of that list is that it cannot be bypassed.

## Immediate Account Init

```toml
[user_registration]
# Ask for the password in the open registration form and init the account
# right away, instead of sending out the password reset Magic Link.
#
# default: false
# overwritten by: USER_REG_DANGER_REG_ACC_INIT_IMEDIATE
danger_reg_acc_init_immediate = false
```

> [!CAUTION]
> **Rauthy must own the account table**
>
> The Magic Link is the mechanism that proves control over an E-Mail address. With this flag, Rauthy
> does not send it out at registration, so anyone who can reach the form takes over the mailbox of
> the address they type in, and Rauthy cannot detect it.
>
> This is only defensible when Rauthy is the source of truth for the accounts on that mail server
> and
> no mailbox is ever created locally on the mail server. A mailbox that exists there without a
> Rauthy
> account is taken by the first person who registers it, and a mail server with a catch-all domain
> cannot be protected by any list at all, so it cannot use this flag.

Rauthy refuses to start with this flag set unless all of these are configured, and it prints the
missing values:

```toml
user_registration.enable = true
user_registration.domain_restriction = '<your domain>'
user_registration.reject_plus_subaddressing = true
user_registration.reserved_names # -> must not be empty
user_values.self_service_email_change_deny = true
user_registration.allow_open_redirect = false
```

The `domain_restriction` is what keeps the form from being usable for the whole world, and
`reserved_names` is a hard dependency: every mailbox name on that mail server must be in that list,
because Rauthy only blocks what it knows about. The list has no effect if the mail server accepts
addresses Rauthy never sees.

What changes on registration with the flag:

- The form shows the password and its confirmation, and it renders the `[passwords]` policy exactly
  like the password reset form does, including the generate button. The account is created with that
  password. There is no Magic Link and no E-Mail.
- The user gets `email_verified = true` from the form, without any delivery to that address, and the
  account can log in immediately.
- There is no separate PoW difficulty for the registration. `pow.difficulty` is global, the login
  uses the same `/pow` endpoint, so raising the difficulty of that endpoint is what makes a
  registration run expensive. The endpoint has no rate limit and no creation bound, by IP or by
  anything else, because it is the gate to the login page.

Self-service E-Mail change must stay denied with this flag, which is why
`self_service_email_change_deny = true` is part of the startup requirement: a user that got an
address through the form must not be able to move the account to another address afterwards.

## Downstream Application Integration

You can integrate the registration into a downstream application on 2 different ways.  
Either use the existing one with redirect hints for improved UX, or fully build your own
registration frontend.

### Redirect Hints

Let's say you have an application that uses Rauthy for user management. You want to improve the
registration flow and your users being redirected back to your downstream app after registration /
password set instead of them "being stuck" on Rauthy's UI, which would be the default flow.

Your app can show a link to the existing registration form with an appended query param to control
redirects. When you append

```
?redirect_uri=https%3A%2F%2Fgithub.com
```

to the link, so you end up with for instance

```
https://iam.example.com/auth/v1/users/register?redirect_uri=https%3A%2F%2Fgithub.com
```

The following things will happen:

1. After a successful registration, the user will be redirected back to the given `redirect_uri`.
2. After the password / passkey has been set using the E-Mail link, instead of being redirected to
   the Rauthy account dashboard, the user will be redirected to the same URI again.

This makes it possible to use Rauthy as your upstream provider without the user really needing to
interact with or know about it in detail, which again leads to less confusion.

By default, the allowed `redirect_uri`s are restricted to all existing `client_uri`s in the
database. They will be compared via `client_uri.startsWith(redirect_uri)`. If you want to opt-out of
the additional redirect_uri checks and configure and open redirect to allow just anything, you can
do so:

```toml
[user_registration]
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
allow_open_redirect = false
```

### Post Reset Redirect

The redirect hint above belongs to a single registration and to the magic link that was created for
it. For every other magic link, like a plain _Password forgotten?_ request, there is a global
default for where the browser ends up after a user has reset their password, or completed the
initial setup of a new account:

```toml
[user_registration]
# The default redirect target for a browser after a user has successfully reset
# their password via a magic link, or completed the initial setup of a new
# account. It can be a relative path, like '/auth/v1/account', or a full URL to
# your own application.
#
# Only used when the magic link itself did not carry a 'redirect_uri', which can
# be set during a user registration, or with a password reset request from a
# client. Such a 'redirect_uri' always has priority.
#
# If this is not set, no 'Location' header will be returned, and the frontend
# redirects to the account dashboard, which keeps the current behavior.
#
# overwritten by: USER_REG_POST_RESET_REDIRECT_URI
#post_reset_redirect_uri = 'https://example.com'
```

The `redirect_uri` of a magic link always wins over this value, and if neither is set, nothing
changes compared to the current behavior.

> [!NOTE]
> The `redirect_uri` of a client is validated against the registered `client_uri`s, unless
> `allow_open_redirect` is `true`. This config value is set by an admin, and therefore trusted, so
> it is not validated.

### Custom Frontend

Depending on your application, you may want to create your own frontend for the registration. For
speed and efficiency reasons, Rauthy does not allow you to overwrite the existing templates, but you
can host your own UI of course.

The registration page is super simple and you can take a look at what it does here:
[page.svelte](https://github.com/sebadob/rauthy/blob/main/frontend/src/routes/users/register/%2Bpage.svelte)

The registration endpoint allows CORS requests. The only thing you need to care about is the PoW
calculation.

1. Accept the input from the user via any form inputs
2. When the user clicks submit, fetch a new PoW from Rauthy via `POST /auth/v1/pow`
3. Solve the PoW using [spow](https://github.com/sebadob/spow)
4. As soon as the PoW is solved, do a `POST /auth/v1/users/register` with the payload

```rust
struct NewUserRegistrationRequest {
  #[validate(email)]
  email: String,
  /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
  #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
  family_name: String,
  /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
  #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
  given_name: String,
  /// Validation: `[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]+`
  #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+"))]
  pow: String,
  /// Validation: `[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]+`
  #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+"))]
  redirect_uri: Option<String>,
}
```

> [!WARNING]
> Do not fetch and solve a PoW when the user has not submitted the form yet!
>
> The PoWs have a very short lifetime by default to prevent them from being used multiple times.
> Rauthy has additional re-use prevention, but a POST to get a PoW will modify the backend state.
> This
> is unnecessary if the user decides to not submit the form at all.
>
> You can configure PoWs with `pow.difficulty` and `pow.exp`.
> Keep in mind, that the `pow.exp` should be a high as necessary but always as low as possible.
