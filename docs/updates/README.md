# Optional public updates — release-driven candidate

The owner approved anonymous opt-in updates from canonical
`rammicz/token-ashtray` GitHub Releases and holds production keys/approves
new releases. The owner's 2026-11-22 clarification rejects recurring
operator maintenance. The active release pipeline publishes an
immutable signed manifest with each approved release: no weekly review,
calendar key renewal, timestamp service or new online signer. Idle months need
no metadata work. Automated CI release workflows only trigger on owner-pushed
`v*` tags.

The [release contract](public-channel-contract.md) defines the single exact
`releases/latest/download/token-ashtray-updates.json` discovery entry, same-repo
stable-tag hop and direct/one exact CDN boundary. [G7](../REQUIREMENTS.md#g7-network-scope-and-implementation-status)
remains default-off; after explicit enable (or a manual **Check for updates**),
opt-in automatic checks/downloads and applies after Quit. No
login/token/cookies/telemetry or arbitrary URL is added. Releases starting with
`v0.3.0` embed the owner's Ed25519 trust root (`src/updates/production-root-v1.json`)
and publish a signed `token-ashtray-updates.json` manifest; public-channel
releases and opt-in auto-updates are live through `v0.7.2`. Native Windows
update-apply QA is not a release gate (owner decision, 9 December 2026).

The [owner operations](owner-signing-operations.md) separate offline root
transition authority from ordinary release approval, bind frozen requests and
signed responses, and describe event-only custody/recovery/publication.
The [new release-manifest fixture](../../tests/fixtures/updates/release_manifest/README.md)
checks signatures, exact identities/redirect observations, root/sequence/version
floors and identical pending retry with public test keys/synthetic bytes.

**Freeze limitation:** GitHub discovery can withhold or replay an old valid
release indefinitely. This design has no cryptographic time-based freshness;
first observation may accept an older authorized upgrade despite a hidden newer
one. Stored floors prevent later rollback, not suppression of unseen releases.
This tradeoff and the exact production profile still require review.

The historical [four-role TUF-style prototype](../../tests/fixtures/updates/offline_prototype/README.md)
and [public ZIP examples](../../tests/fixtures/updates/public_channel/README.md)
retain their original evidence, not active expiry/entitlement/service
requirements. Existing signing-request fixture work
remains separate. [Package compatibility constraints](package-compatibility-addendum.md)
and the unsigned inspector still inform real artifact verification; old transport/
renewal assumptions in historical research do not override the current contract.

No public project manifest or package is proved by an unrelated GitHub probe or
these offline fixtures alone; end-to-end N→N+1 upgrade evidence across two
signed releases remain a separate verification step; native Windows
update-apply QA is not a release gate (owner decision, 9 December 2026).
