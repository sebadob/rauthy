# Rauthy — Code Map & Coding Rules for Agents & Contributors

> Code map plus the rules every change must follow: it tells you _where things are_ so you can read
> the code directly. Maintenance rule: if you change the code layout, check whether mentions in this
> file need an update before git commit. Markdown files wrap lines at 100 characters.

## Before submitting a PR

Never submit a PR without an explicit local (!) review and approval from a human first. Once
approved, open it as a Draft and leave "Ready for Review" as a manual action for a human after
another check — worker runs are expensive, so mention in the chat when it actually is ready. Run
`just pre-pr-checks` before a push (the Postgres tests can be excluded when no custom queries were
modified).

Every PR MUST also update [CHANGELOG.md](./CHANGELOG.md) BEFORE you push — the entry is part of the
PR itself, never a later one. Add it under `## UNRELEASED` in the fitting section (`Breaking`,
`Changes`, `Security`, ...), and end every section with a link to the PR that did the change,
exactly like all existing entries: `[#2149](https://github.com/sebadob/rauthy/pull/2149)`. That
link MUST be the PR only — never an issue, never anything unrelated.

## Repository layout

- `src/` — Rust workspace (all backend crates)
- `frontend/` — SvelteKit UI, compiled into static HTML for any production build. The login page is
  `frontend/src/routes/oidc/authorize/+page.svelte`
- `book/` — mdBook source for user-facing docs (`docs/` = built site), not contributor docs. Built
  with `mdbook-0.5`, which renders callouts as native admonitions
- `rauthy-client/` — Rust client library + examples
- `CONTRIBUTING.md` provides important information for getting started

## `just` recipes ([justfile](./justfile))

[just](https://github.com/casey/just) runs any action you need to work on this repository. If a
manual command misbehaves, look at the recipes. `just -l` lists them all.

## Integration Tests

The suite is **one** test binary —
[src/bin/tests/integration/main.rs](./src/bin/tests/integration/main.rs), one module per area,
pinned by `autotests = false` and two `[[test]]` blocks in
[src/bin/Cargo.toml](./src/bin/Cargo.toml). Cargo links the whole dependency graph once per test
target (~1400 units each), so a loose test file is not free. The only second target is
[src/bin/tests/ip_blacklist.rs](./src/bin/tests/ip_blacklist.rs), which blacklists the source
address the whole suite connects from, so no other test may overlap its window. It reuses the very
same helpers via `#[path = "integration/common.rs"]`, never a copy.

The suite runs under [cargo nextest](https://nexte.st), one process per test.
[.config/nextest.toml](./.config/nextest.toml) sizes the global pool with `test-threads =
'num-cpus'` and caps the `backend` group at four concurrent integration tests (matching
`hashing.max_hash_threads` in `config-test.toml`). `ip_blacklist` demands every global slot.
`cargo test` applies none of these limits.

```sh
cargo nextest run -p rauthy --test integration                     # the whole suite
cargo nextest run -p rauthy --test integration users::             # one area
cargo nextest run -p rauthy --test integration users::test_users   # one test
cargo nextest run -j 8                                          # global pool; backend stays capped
cargo nextest run -p rauthy --test integration --run-ignored only  # the manual measurements
```

How a test runs must not matter: full suite, one area, one test, any order, any number of times, on
a backend that has been running for a week. Only two tests are `#[ignore]`: `auth_flow::test_certs`
rotates the signing key set (37 s, invalidates every other token), and
`auth_flow::test_concurrent_logins` is a load measurement ending in a deliberate `assert_eq!(1, 2)`.

Every test expects a backend on :8081 with the seeded bootstrap data (init_client /
init_admin@localhost), started with `just test-backend` (backend only), `just test-hiqlite` or
`just test-postgres`. The recipes set `PUB_URL=localhost:8081 RP_ORIGIN=http://localhost:8081`.

Anything a test needs comes in through the public API. When the public API cannot deliver it, the
dev-only endpoints under `/dev/{typ}`
([src/api/src/dev_only/dev_handler.rs](./src/api/src/dev_only/dev_handler.rs)) exist for exactly
that — dev mode only, never public API. Example: a password reset magic link leaves the backend
only via mail, so `/dev/magic_link` returns the id of the user's current reset link, just like
`/dev/otp_code` returns an emailed OTP code.

## Crate map (src/)

| crate          | responsibility                                                                             |
| -------------- | ------------------------------------------------------------------------------------------ |
| `bin`          | Main binary: CLI args, server bootstrap, TLS, middleware wiring (`main.rs`, `server.rs`)   |
| `api`          | HTTP handlers only (actix), one module per area — no business logic                        |
| `service`      | Business logic. The OIDC flow lives in the `oidc/` subdirectory (simple endpoints skip it) |
| `data`         | Entities + DB methods (`entity/`), migrations, config (`rauthy_config.rs`), email          |
| `api_types`    | Request/response types shared with the frontend                                            |
| `error`        | `ErrorResponse` — the error type for all `Result`s in this repo                            |
| `jwt`          | JWT/JWK handling (access tokens, signing keys)                                             |
| `middlewares`  | actix middleware: `ip_blacklist`, `csrf_protection`, `principal`, `logging`                |
| `common`       | Shared utilities (base64, `get_rand`, IP extraction, …)                                    |
| `ldap`         | Read-only LDAPS server (bind / search / Who Am I) on top of `service` + `data`             |
| `macros`       | Proc macros                                                                                |
| `notify`       | Slack / Matrix notification sending                                                        |
| `schedulers`   | Background jobs (expiry cleanup, etc.)                                                     |
| `wasm-modules` | WASM helpers for the frontend                                                              |

## Rules for writing new code - MUST follow!

### Work style and mindset

- **Trust the compiler!** Never dig through code manually when a compiler or test setup answers the
  question. Change the type, add the enum variant, run `cargo check` — it lists every affected place
  instead of pre-searching usages by hand. Always tests first, manual analysis only for what stays
  unclear afterwards. After modifying code, `cargo clippy` must be clean.
- **KISS ("Keep it simple, stupid")** Simple code is good code, as long as it solves our problem.
  Don't overcomplicate things. Use what's already there, in the project and in the ecosystem. If a
  (widely used) crate solves our problem, use it instead of writing our own implementation. This
  only applies to Rust. For JS / TypeScript, never add dependencies on your own — there, we always
  prefer our own impl.
- **No "Clean Code" anywhere** The "Clean Code" principle is garbage. It makes code hard to follow
  and very slow. Don't write many tiny functions that live all over the place. Avoid callback
  functions as parameters just to make testing easier. If you need a bigger setup to test something,
  initialize values for testing only, or use proper integration tests when more pieces than a simple
  function need covering (e.g. API behavior, DB calls, ...).
- **Make invalid states unrepresentable.** Push invariants into types: enums instead of bool flags
  and "must be X if Y" comments, newtypes for units and IDs, fallible constructors that validate
  once. Then the compiler enforces what a comment only requests.
- **Application code is not library code.** Library code (anything with external users) follows the
  API-design rules below strictly.
- **Let the tools do the work.** rustfmt owns formatting, clippy owns idiom checks, the compiler owns
  memory safety. Spend your attention on design.

### Ownership and borrowing

**Prefer unique ownership.** `Rc`/`Arc` only when shared ownership is part of the design,
`RefCell`/`Mutex` only when interior mutability is. They move checking from compile time to run
time, so use them on purpose.

**Don't clone to make the borrow checker stop complaining.** A clone that exists only to end a borrow
produces a silent copy whose later changes are lost. Try these first, in roughly this order:

1. Extend a temporary with a named `let`, or shorten a borrow with a block.
2. Split a long expression into typed intermediates so the failing step is visible.
3. Move a field out of `&mut self` with `std::mem::take` (needs `Default`), `std::mem::replace`, or
   `Option::take` instead of cloning it.
4. Split a large struct into smaller ones so disjoint fields can be borrowed separately. The compiler
   tracks disjoint field borrows inside one function, but not across method calls.
5. Clone small, immutable data deliberately, and say so in a comment if it's not obvious.
6. Use indices into an owning `Vec`, or `Rc<RefCell<_>>` with `Weak` back-pointers, as a last resort.
   Avoid self-referential structs.
7. Avoid `Vec` allocations when an Iterator is all you need.

```rust
// Move out of a &mut enum without cloning.
fn a_to_b(e: &mut MyEnum) {
    if let MyEnum::A { name, x: 0 } = e {
        *e = MyEnum::B { name: std::mem::take(name) };
    }
}
```

**Accept the most general borrowed type.** `&str` not `&String`, `&[T]` not `&Vec<T>`, `&T` not
`&Box<T>`, `Option<&T>` not `&Option<T>` — deref coercion lets callers pass owned values, borrows, or
literals. Where you only read a path, string, or byte buffer, `impl AsRef<Path>` / `AsRef<str>` /
`AsRef<[u8]>` is fine on parameters (never on struct fields — store `PathBuf` and `String`). Library
code that only iterates takes `impl IntoIterator<Item = T>`, application code may take `&[T]`.

**Take ownership only when you need it, and then by value.** A function that stores or consumes its
argument takes `T`, not `&T` plus an internal `.clone()`. Read-only takes `&T`, in-place mutation takes
`&mut T`. Return multiple values as a tuple or struct, not through `&mut` out-parameters (reusing a
caller-owned buffer, as `Read::read` does, is the exception).

**Prefer owned data in structs.** A struct holding `&'a T` forces a lifetime onto every container.
Owning a `String` or `Vec<u8>` is usually simpler and rarely the bottleneck. When a type does carry a
lifetime, name it descriptively (`'src`, `'conn`). `'_` and `'a` are fine on simple functions.
Exception: structs that only deserialize an input, e.g. parsing a downloaded JSON blob.

**Keep `Rc`, `Arc`, `Box`, and `RefCell` out of public signatures.** Take `&T`, `&mut T`, or `T` and
let callers decide how to own things. A service that must be shared implements a cheap `Clone` by
wrapping its state in `Arc<Inner>` internally.

### Naming

- No `get_` prefix on getters: `fn len(&self)`, `fn name(&self) -> &str`, `fn name_mut(&mut self)`.
  Bare `get` only when there is one obvious thing to get (`Cell::get`). Related: `set_foo(T)`,
  `take_foo()`, `with_foo(|f| ..)`, and unsafe `_unchecked` siblings for checked accessors.
- Conversion prefixes signal cost and ownership: `as_` (free), `to_` (expensive), `into_` (consumes
  `self`). Put `mut` in type order: `as_mut_slice`, not `as_slice_mut`.
- Constructors: `new` (primary), `with_capacity` / `new_with_foo` (variants), `try_new` (fallible),
  `from_foo` (conversion, pair important ones with a `From` impl). I/O resources use domain verbs:
  `File::open`, `TcpStream::connect`.
- `iter` / `iter_mut` / `into_iter` return types named `Iter` / `IterMut` / `IntoIter`, `keys()`
  returns `Keys`.
- Error types read verb-object-error: `ParseBoolError`, not `BoolParseError`.
- Avoid weasel suffixes `Service`, `Manager`, `Factory`, `Helper`, `Util`. Name the thing it is
  (`Bookings`, `Dispatcher`, `FooBuilder`). Don't repeat the module name in the type (`foo::Id`, not
  `foo::FooId`). Avoid abbreviations an outsider wouldn't know.
- If you implement `len()`, implement `is_empty()`.
- Feature names are bare: `std`, `serde`, `alloc`, never `use-std` or `no-std`.

### Model the domain with types

- **Newtypes** for semantic distinctions: `Miles(f64)` and `Kilometers(f64)` cannot be mixed where a
  type alias can. Add `#[repr(transparent)]` when layout matters, derive or forward the traits you
  need (`derive_more` cuts boilerplate). A newtype encoding an invariant (`Month`) validates in a
  fallible constructor (`TryFrom`, `FromStr`, `try_new`) and never offers an infallible `From` from
  the raw type.
- **No `bool` parameters in public or shared signatures.** `report(true)` is unreadable at the call
  site and cannot grow a third mode. Use a two-variant enum or two methods. Exception: a private
  helper whose call sites sit a few lines away. When refactoring, an existing `bool` parameter is a
  smell to remove, not a detail to preserve.
- **Named fields over tuples**, except single-field newtypes and very local code.
- **`Option` for absence, never sentinels** such as `-1` or `""`. **Data-carrying enums** instead of
  "field X is only meaningful when Y is set".
- **Enums are always exhaustive. Never use `#[non_exhaustive]`.** An exhaustive `match` tells every
  caller about a new variant, and a new variant is a breaking change you name in the changelog.
  `#[non_exhaustive]` moves that break into the user's next compile and forces a `_ =>` arm on code
  with no unknown case. Untrusted input gets a real catch-all variant instead: `#[serde(other)]` on a
  unit variant deserializes anything unknown into it.
- **Use the strongest std type:** `PathBuf` / `&Path` for paths, `Duration` for spans, `NonZeroU32`
  internally only (plain integers at API boundaries).
- **Two or three primitives stay primitives** in application code (`Option<i64>` ids, timestamps as
  `i64`), matching the DB and protobuf boundary. What makes them safe is the `debug_assert!` at the
  boundary (see Errors and panics), not a wrapper. The existing `pub type UserId = i64` aliases are
  legacy IDE hints — don't add new ones, turn one into a real newtype only when an invariant is
  attached.
- **Independent flags** use the `bitflags` crate, an enum models exactly one choice.

### Refactoring someone else's code

- Fix every smell the request is about, not just the cheap ones: borrow-checker clones, `&String` /
  `&Vec<T>` parameters, `unwrap` on recoverable fallible paths, `Rc<RefCell<_>>` in signatures,
  `get_` getters, `bool` parameters, `+` string concatenation, `#![deny(warnings)]`, error types
  without `Error`, nondeterministic `HashMap` iteration in output.
- Preserve quirks you don't understand and flag them to the user, rather than silently "fixing" them.
- When the module has no tests, pin the current behavior with a few before touching it. Anything the
  compiler already sees through (types, signatures, enum variants) needs no pinning: change it and
  let `cargo check` list every affected place.

### Errors and panics

Pick the mechanism by contract:

| Situation                                                                                              | Use                                                                                                            |
| ------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------- |
| Absence is normal (`first()`, `checked_add`)                                                           | `Option<T>`                                                                                                    |
| Recoverable at runtime: input, parsing, network, DB, I/O                                               | `Result<T, E>` — never `panic!` here                                                                           |
| The caller may need to know what went wrong                                                            | `Result<T, E>`                                                                                                 |
| A bug or violated invariant inside your code                                                           | `debug_assert!` / `panic!` / `expect("why")`                                                                   |
| Unrecoverable error like parsing config at startup, a port that is taken, a handler that cannot be set | `panic!` / `expect("why")`                                                                                     |
| Data from our own database that can never be wrong                                                     | `debug_assert!` for the invariant, `panic!("Invalid alarm trigger in DB")` when a match arm truly cannot exist |

**Panics are not exceptions.** A panic means "stop now". Never use one to report bad input, never
rely on `catch_unwind` for control flow (it does nothing under `panic = "abort"`), never catch a
panic and continue inside a library. Pair a justified panicking convenience with a fallible API
(`v[i]` / `v.get(i)`, `new` / `try_new`) and document it under `# Panics`.

**Every intentional panic carries a message with the relevant values:**
`assert!(buf.len() >= HEADER, "buffer too small: {} bytes", buf.len())`. Prefer `expect("reason")`
to `unwrap()`, and don't restate the condition as the message.

**Pattern-match instead of check-then-unwrap:** `if let Some(v) = opt` or `let Some(v) = opt else`,
never `if opt.is_some() { opt.unwrap() }`.

**Lock poisoning is fatal:** `.lock().expect("lock poisoned")`, never recover with `into_inner`.

**Guard the boundaries with `debug_assert!`.** Where an invariant cannot live in the type system —
common in an application with a database — assert it where the data enters:
`debug_assert_eq!(task.id, log.task_id)`. Free in release, catches every violation in dev, cheapest
documentation of "the caller must guarantee this". An invariant a `debug_assert!` guards must never be
"fixed" by a newtype the caller has to construct, unless the value also crosses untrusted input.

**Data from our own database is not untrusted input.** A schema-constrained column value may
`panic!("Invalid alarm trigger in DB")` when the DB returns something else, and a `From<i32>` for a
DB-backed enum may map the unknown case to the default variant when one exists. Anything arriving
from outside the process — headers, JSON, protobuf, multipart, the network — goes to `Err`, always.

**Destructors never fail, panic, or block.** Provide `close(self) -> Result<()>` for fallible
teardown, let `Drop` do best-effort cleanup.

**Document failure modes:** `# Errors` for any `Result`, `# Safety` for every `unsafe fn`, and a
`# Panics` block whenever a function can panic on specific input, even private ones in a standalone
app.

### Everyday idioms

- **Iterators over hand loops** when the pipeline is short and reads top-down: `.filter().map().collect()`,
  `.any()`, `.sum()`, `.fold()`. Collect fallible steps into `Result<Vec<_>, E>` and apply `?`. Keep an
  explicit `for` loop when the body is large, does several jobs, or needs awkward early returns. Bind a
  long chain to a named variable, prefer `for x in it` to `.for_each(|x| ..)`. Exception: when you know
  the necessary target capacity, pre-allocate and use a traditional loop instead of `.collect()`.
- **`Option` / `Result` combinators** (`map`, `and_then`, `ok_or_else`, `unwrap_or_else`, `as_ref`,
  `as_deref`) when clearer than `match`, and `match` when not.
- **`format!` / `write!`** with inline args (`format!("{name}: {count}")`), not chained `+` or
  `str::replace`. `write!` into an existing buffer in hot paths. Inline only if **every** arg can be
  inlined — never mix inline and positional in one call, and only while the line stays under 100
  characters. Readability wins over cleverness.
- **Never hand-craft JSON.** `serde_json::json!` and hand-built `serde_json::Map` are forbidden. Model
  the payload as a `Serialize` struct and let serde produce the bytes — hand-rolled JSON is untyped, so
  a renamed field or wrong nesting only fails at runtime, far from the cause. Exception: tests and
  dev-only fixtures building throwaway payloads.
- **Fail fast at the top.** Check the precondition, `return Err(..)` right there, happy path at one
  level of indentation. Guard clauses beat pyramids of `if let Some(..)` blocks, and in a `match` the
  error arm comes before the happy one.
- **`#[inline]` on tiny helpers** (`crc`, `is_min_len`, an `f64_to_f32` guard) that a hot path calls
  in a loop. Exception to the no-tiny-function rule (see Code style and layout): the function exists so
  the call site reads as intent, and `#[inline]` makes it free.
- **Drop guards for cleanup** on early return or unwind, bound to a name (`let _guard = ..`), because
  `let _ = ..` drops immediately.
- **Closures capturing mixed ownership:** rebind in a block, then `move`:

    ```rust
    let job = {
        let cfg = cfg.clone();
        move || run(cfg, data)
    };
    ```

- **Import style:** one `use` per module path (`use foo::bar::{Bar, Baz};`, never nested). Same-application
  and std imports are used unqualified (`Regex`), std functions stay qualified by the imported module
  (`use std::mem;` then `mem::take`). Import a trait inside the function that needs it unless the whole
  file uses it. No globs except `use super::*` in tests, `use Enum::*` in a matching function, and a
  framework prelude like `use bevy::prelude::*`.
- **Import order:** own-crate (`use crate::...`) first, then external crates and std together in one
  alphabetical block, no blank lines between groups — RustRover's default layout, don't fight it.
- **Calling external code:** prefix 3rd-party items with their module so the origin is obvious
  (`header::InvalidHeaderValue`), unless names can collide (`time` crate: `tokio::time::`). Same-application
  imports (even cross-crate) are always direct. Std (`std`, `core`, `alloc`) is imported directly, never
  treated as external.
- **Magic numbers** become named `const`s with a doc comment saying where the value comes from and what
  changing it affects.
- **Logging:** structured events through `tracing` or `log`, not `println!` / `dbg!`, except a CLI's own
  stdout output.

### Documentation and comments

Doc comments below are for a crate others depend on. In a standalone app, names carry the story and
comments stay at the exceptions: why something is not obvious, and `# Panics`. The exception in an app
is code that is genuinely hard on first read — an RFC parser, a wire format, a state machine, a protocol
quirk, a deliberate non-obvious decision. That code gets dense comments, because the next reader must
verify it against the spec. Plain CRUD and route handlers get none. A spec-written module that might
become its own crate gets documented like the library it may become.

- `///` on every public item, `//!` at the top of every public module and the crate root. First sentence
  is a single line of about fifteen words (it becomes the listing summary).
- Sections in this order, as applicable: `# Examples`, `# Errors`, `# Panics`, `# Safety`. Examples use
  `?` with `fn main` hidden behind `# ` lines, never `unwrap()`. Describe parameters in prose, not tables.
- Document what the signature can't say: preconditions, side effects, ownership transfer, complexity, why.
  Don't restate the type or the name. NEVER explain function internals in comments — the caller doesn't
  care how the goal is achieved. Function names say everything, a comment is only acceptable when the name
  is too long or unclear. Private functions basically never need comments.
- Link items with ``[`Type`]``. Hide impls users never trigger with `#[doc(hidden)]`.
- `//` comments explain why, not what: `// SAFETY:`, `// TODO(issue-123):`, non-obvious magic values,
  workarounds with a link. No design journals or rule-compliance tables. Document the end state.
- **Comments outlive the issue.** They must read correctly the second they land on `main`, for a reader
  who never saw the ticket. No issue/PR numbers, no internal decision tags ("D3", "phase 2"), no "as
  decided", no "was broken before X", no "added in v0.36 for Y". History lives in git log, the commit
  message, and the changelog. `// TODO(issue-123):` is the exception — it points at work to do.
- **Commented-out code and `TODO`s are deliberate** when work is in progress or the code may be needed
  soon — leave them alone unless asked. `#[allow(dead_code)]` on the same items is equally deliberate.

### Tests

- **CRUCIAL:** NEVER degrade production efficiency or performance for easier testing. Adopt testing to
  production code and avoid expensive patterns.
- Unit tests in `#[cfg(test)] mod tests { use super::*; }` for private internals, integration tests in
  `tests/` for anything reachable through the public API (prefer that location when either would do).
  Doc examples are tests too. Unit tests run without any backend.
- **A database in a test is always an integration test.** Never fake a DB inside a unit test, never open
  a real one from `#[cfg(test)]`. Anything touching a DB runs in `src/bin/tests/` against a running
  backend: via the public API, or via dev handlers when the public API cannot reach the case (the
  exception to the mockability rule below). Existing fake-DB and `RAUTHY_TEST_PG_URL` unit tests are
  legacy: not a template, to be removed long-term.
- SQL queries need no unit tests: the `sql!()` and `sql_map!()` macros validate every statement against
  the schema at compile time, so typos and renamed fields fail the build instead of hiding in a test
  restating the query.
- Test observable behavior and properties (monotonic, round-trips, idempotent), not restated constants
  or mirrored branches.
- **New tests go inside the integration binary, never next to it.** A new area is one module file under
  [src/bin/tests/integration/](./src/bin/tests/integration/) and one `mod` line in its `main.rs`. Helpers
  live in [common.rs](./src/bin/tests/integration/common.rs), macros at the crate root:
  `use crate::{expect_status, expect_status_json};`. Name a test after what it tests, keep it
  self-contained, delete everything it created.
- **Never mutate what another test depends on.** No rotated client secret of a seeded client, no global
  password policy left changed, no logout of `init_admin` (ends every session of that user), no
  blacklisted source address, no renamed seeded role, no rotated signed key set. Create your own user /
  client / group / role / cust-attr with a `new_store_id()` suffix (`.to_lowercase()` for emails:
  Rauthy lowercases them, and the email rules reject a space), work on it, assert, delete it. A test that
  only passes alone, in a specific order, or on a backend it wiped itself is a bug in the test.
- **Every password a test sets satisfies the strictest policy the suite installs.** `password_policy::STRICT_RULES`
  is global and live while other tests run: len 12, 2 lower, 3 upper, 4 digits, 5 special. Use
  `common::USER_PASSWORD`. When a test changes a password, give it a second policy-compliant one —
  `not_recently_used` rejects a recently used password.
- Write a failing test before fixing a bug. Cover each feature combination and each platform-specific path.
- Anything doing I/O, time, randomness, or network must be mockable: `new_mocked() -> (Self, MockCtrl)`
  behind `test-util`, not a `Default` performing I/O.
- Fuzz parsers of untrusted input with `cargo fuzz`. Benchmark with `criterion` or `divan` and
  `std::hint::black_box`. Run Miri over `unsafe`.
- Assertions get context: `assert_eq!(got, want, "input {input:?}")`.
- A test that can fail returns `Result<(), Error>` and uses `?`. `pretty_assertions::assert_eq` where
  structs are compared, `rstest` for parameterized cases. A test-only helper is `#[cfg(debug_assertions)]`
  and says so in one line.

### Performance, in order

Keep performance in mind always: borrow wherever possible, avoid unnecessary clones and allocations, use
the correct data structure. Those are free and need no measuring. Anything bigger gets measured first.
When optimizing: `Vec::with_capacity` or `collect()` over push loops, reuse caller-owned buffers in hot
APIs (`fn read_into(&mut self, buf: &mut Vec<u8>)`), `Box<[T]>` / `Box<str>` / `Arc<str>` for long-lived
immutable sequences, `shrink_to_fit` on long-lived collections built without reservation, `ahash` only
for trusted keys, batch work instead of per-item locking. Derive `Copy` for small plain types, never large
ones. Re-use buffers instead of re-allocating (long-lived connection task, protocol parser). Anything built
once per process is a `LazyLock` / `OnceLock` static (std only, no `once_cell`): compiled regexes, encoder
params, channel senders, the config.

### Code style and layout

- **Ordering inside files:** `use` imports → `mod` definitions → `static` → `const` → rest.
- **Naming this codebase uses, keep using:** route handlers named after the HTTP verb (`get_events`,
  `post_event`, `put_event`, `delete_event`). DB entities: the struct is the row, `impl` owns its SQL
  (`insert`, `find`, `find_for_x`, `update`, `delete`), queries in raw strings with uppercase keywords
  and params through the crate's `params!` macro. The local receiving a constructed or fetched entity is
  `slf`. Short domain abbreviations are fine when the domain uses them (`cal`, `ev`, `txn`, `res`, `err`,
  `typ`, `buf`, `uid`, `ts`), invented ones are not. A crate's copyright header line stays on its
  `lib.rs` / `main.rs`.
- **Every function triggering a database call is prefixed with what it does** — `insert_`, `upsert_`,
  `update_` (or `set_`), `delete_`, `find_` (always SELECT, never modifies), `exists` (a SELECT is fine
  there). The name alone must reveal the expensive DB round-trip. Bare intent names like `complete` or
  `pending` don't qualify — `update_complete` and `find_pending` do.
- The main `pub` function of a module comes first, all helpers afterwards, never before it.
- Multiple functions or blocks serving one logical purpose (e.g. managing a global TLS CA) go into a
  `struct` + `impl`, not bare functions. Single helpers stay free functions.
- Multiple params of the same type get wrapped in new `struct`s so the call order cannot be mixed up. A
  DB-model constructor mirroring a query may keep its arguments and
  `#[allow(clippy::too_many_arguments)]`.
- No new function under 3 lines, no code outsourced into a function called from a single place, except
  for unit testing. Public crate API, trait impls, and `#[inline]` hot-path helpers are exempt.

### Translations

- **German has no salutation. Ever.** New German translations must not address the reader at all — no
  `Sie`/`Ihr`/`Ihnen`, no `du`/`dein`. Rauthy runs in private setups where `Du` would be right and
  enterprise setups where `Sie` would be right, so any salutation reads wrong in one of them. Write
  impersonal: infinitives and passive constructions. `Wählen Sie Ihre Bestätigungsmethode` becomes
  `Bestätigungsmethode wählen`, `Ihre E-Mail Adresse` becomes `die E-Mail Adresse`, `Bitte prüfen Sie
  Ihren Posteingang` becomes `Bitte den E-Mail Posteingang prüfen`. Applies to the UI locale files in
  [frontend/src/i18n](./frontend/src/i18n/), the email strings in
  [src/data/src/email/i18n](./src/data/src/email/i18n/), and the defaults in
  [src/data/src/rauthy_config.rs](./src/data/src/rauthy_config.rs). A `Sie` meaning _they_ or _it_
  (`Diese Gruppe ist speziell. Sie ist unveränderlich`) is not a salutation and stays.
- **Translate, do not copy.** A German locale value still equal to the English string is a bug, not a
  fallback.

### Final checklist

Before returning Rust code, confirm:

- `cargo +nightly fmt --all`, `cargo clippy --all-targets -- -D warnings`, and `just test` are clean
- Nothing fallible at runtime is `unwrap()`ed, every `expect`/`assert`/`panic` in production code carries
  a message with the relevant values, `debug_assert!` guards what types cannot express, unwraps in tests
  (or on provably infallible calls) are fine
- No `.clone()` whose only job is to satisfy the borrow checker
- No globs (bar a framework prelude), no preludes of your own, no leaked third-party types
- Every function that can panic on expected input has a `# Panics` block, private ones included
- No comment needs the issue, PR, plan, or roadmap point that produced it to be understood
- Files ordered `use` → `mod` → `static` → `const` → rest, each module's main `pub` item above its helpers
- No function under 3 lines, no helper called from a single place (`#[inline]` helpers exempt)
- Multiple same-type params wrapped in `struct`s so they cannot be swapped
- Anything unclear was asked about, not guessed
