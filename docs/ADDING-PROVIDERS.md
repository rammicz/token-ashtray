# Adding a new subscription provider

Methodology for extending the board to a new AI subscription. Companion to
[DATA-SOURCES §11](DATA-SOURCES.md#11-how-to-add-a-new-provider) (the quick
recon pattern) and [REQUIREMENTS §3](REQUIREMENTS.md#3-non-goals) (the hard
boundaries). Read both first; this document explains how to choose a route and
what "done" looks like.

## The question that decides everything

**Which app or CLI on this machine already holds a login for this
subscription?**

If nothing installed on the machine can authenticate to the provider, the
provider is out. We do not ask the user to paste an API key, scrape a browser
cookie store, decrypt an OS credential store, or guess an endpoint from
documentation. Other local boards apply the same bar — Riah Usage phrases it
as "which app on this computer already holds a login for it?" and lists
Mistral's API product as "out on purpose — the board never asks for an API
key". A provider we cannot pull honestly is reported as unsupported, not
approximated.

## The two honest routes

**Route 1 — on-disk login, direct HTTP.** The CLI persisted its credential in
a readable file (`~/.<tool>/`, `~/.config/<tool>/`, `%APPDATA%`, …). Read the
token, call the vendor's own usage API with it, normalise the response. This
is the Claude / Codex / Grok / Kimi / Copilot / legacy-Gemini pattern. Prefer
JSON; SQLite next; protobuf last. Record whether a refresh exists and whether
writing the file back would break the CLI.

**Route 2 — CLI-owned auth.** The login lives in the OS keyring or an OIDC
flow that cannot be read from disk. Then invoke the vendor's own first-party
helper and let *it* authenticate itself, read-only:

- Antigravity: `agy -p "/usage" --output-format json` (documented read-only
  quota command, CLI 1.1.11+).
- Mistral Vibe: `vibe-app-server` over stdio JSON-RPC
  (`initialize` → ephemeral `session/start` → `account/read` → `session/stop`)
  in an isolated temporary home with telemetry disabled.

The app never touches the credential store; the helper owns it. Zero model
turns, no interactive authentication, bounded execution.

**Never**, on either route: OS keyring / DPAPI / Keychain reads, browser
automation, pasted keys, speculative endpoints, or any call that spends quota
just to measure it.

## Recon, before writing code

1. Find the login on disk (or name the helper that holds it).
2. Find the endpoint — watch the CLI's traffic while it renders quota, grep
   its logs for hostnames, or read the XHR its own dashboard makes. Reading
   the first-party CLI's source for endpoint and field names is the cleanest
   evidence (it is a fact, not protected expression — see §Licensing).
3. Record the response shape: which field is *used*, which is *limit*, which
   is *reset*; whether percent arrives as 0–1 or 0–100; what zero and missing
   mean (a zero-entitlement window is not a manufactured limit).
4. Decide the refresh story: access token only, or access + refresh?
5. Write it down in DATA-SOURCES.md **first**, then implement against the
   record.

## Operational contract

Everything that crosses a process or network boundary is bounded and isolated:

- **Bounded I/O.** Explicit timeout per attempt, output size caps,
  `kill_on_drop`, clean reap before temp-dir cleanup. No unbounded waits — a
  helper that never answers must fail, not hang the board.
- **Isolation.** A fresh temporary home/config for any spawned helper; no user
  plugins, hooks or MCP servers; no writes into the user's app directories;
  `CREATE_NO_WINDOW` on Windows.
- **Transient stalls get one retry, inside a known budget.** Vibe: an 18 s
  attempt, then one 25 s retry, then failure. The provider declares its total
  via `Provider::poll_timeout()`; the scheduler's default (20 s) stays for
  everyone else.
- **Failures must be actionable.** Name the step that failed and offer a way
  out when one exists — Vibe's hint points at the `MISTRAL_API_KEY` HTTP path,
  which never starts the server at all.
- **Host fragility is part of the design.** The same adapter can stall on the
  machine: on 2026-12-15 a wedged Windows WMI service made Python 3.14's
  `platform` module — which queries WMI at import — silent for minutes, and a
  healthy Vibe install looked broken. Timeouts, retries and hints exist for
  hosts like that, not just for buggy code.

## Evidence bar

- **Recorded first.** Observed behaviour (credential paths, endpoints, field
  names, status semantics) goes into DATA-SOURCES.md as facts before or
  alongside the implementation.
- **Live check when possible.** One owner-authorized, read-only poll against a
  real account, with the date and result noted. Otherwise the provider stays
  explicitly unverified — see the historical notes in DATA-SOURCES §12.
- **Fixtures mirror shape, never accounts.** Synthetic structural fixtures go
  in `tests/fixtures/` with provenance (PROVENANCE.md); captured payloads are
  scrubbed and labelled as captured.
- **Tests per route.** Parser tests against fixtures; for Route 2, a fake
  helper script exercising the full RPC exchange, plus platform tests for the
  spawn contract (isolated home, no console window, timeout and oversize
  behaviour).

## Mapping onto the card

- One `Meter { label, used_percent (clamped 0–100), resets_at }` per window;
  the plan name and price only when the API states them — no marketing prices
  inferred from tier names.
- Status semantics: missing/expired login → `Reconnect` with the login hint;
  provider-side failure or an unrecognised payload → `Error`; a successful
  poll clears stale detail. Never show a stale meter as if it were live.

## Related approaches (for context, not templates)

- **On-disk token reads** — Riah Usage and this app share the pattern.
- **CLI answers for itself** — Riah's Antigravity row (`agy -p "/usage"`) is
  the same idea as our Route 2; Vibe simply lacks a one-shot "print usage"
  flag, hence the JSON-RPC session dance.
- **Proxy metering** — tools like Mistwatch sit between the coding tool and
  the API and count traffic in a local proxy. That is a rate-limiter product
  shape, not a read-only board; it also depends on the vendor counting
  proxied traffic as the subscription's own, which is a policy we do not get
  to choose.