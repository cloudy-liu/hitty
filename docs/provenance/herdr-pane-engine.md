# Herdr-core pane engine references

The optional client in `crates/hitty-core/src/daemon/hc.rs` follows the framed
stdio client and binary-discovery patterns in **herdrdev/herdr-app**, licensed
under Apache-2.0. It is adapted to Hitty's synchronous pane IO and daemon
lifecycle; it is not an independently invented protocol.

The reference files used during the spike match revision
`f6fe216e3078225619621174e62b8b4d8cc56513` after normalizing text line endings:

| File | SHA-256 of upstream bytes |
| --- | --- |
| `src/hc.rs` | `1cdb9cc86209463508c6ed0450de78b2ff13717face14d0333449d186b0ee8bf` |
| `src/core_bin.rs` | `ec7d7be29f1c6c8cef0a95985295e8716110e8b86b9959317804d0f3bda4e14c` |
| `LICENSE` | `c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4` |

Reference repository: `https://github.com/herdrdev/herdr-app`.
That revision has no `NOTICE` file; `THIRD-PARTY-NOTICES` is empty. No third-party
vendored code, dependencies, installer, or binary is copied from herdr-app.
The Apache-2.0 license is retained at the repository root and the adaptation
is credited in `NOTICE` and the client module's header.

Hitty-specific changes include profile-scoped terminal labels, the existing
prepared shell environment, compatibility gates, bounded startup waits,
PTY-trait adapters, shared reattachment state for all IO handles, lifecycle
snapshots, preserved daemon shutdown, pane-ID recovery, explicit close cleanup,
and isolated fake/real-core tests. The original spike reused Hitty's
display-color cache and status pipeline.
The primary-backend work below extends those interfaces.

The protocol contract was checked against **herdrdev/herdr-core v0.1.15**:
`hc schema` from the installed executable, the framed protocol documentation,
and the tag's terminal status/message implementation. The implementation speaks
generation 1 and requires a core version of at least 0.1.15. These are reference
and compatibility facts, not new dependency pins or bundled software.

## Primary-backend protocol and installation

The November 29, 2026 implementation uses the generation-1 contract from
**herdrdev/herdr-core 0.1.21**, source revision
`1b0393f80c35b1dae34f37934d33d0144a8fc8d7`. Reference paths are relative to
`crates/herdr-core/src/` in that repository:

- `api.rs`, `api/types.rs` and `api/waiting.rs`: guarded terminal sends,
  caller-associated waits, status and lifecycle results.
- `wire.rs` and `input.rs`: framed automatic terminal input and the distinction
  between terminal replies and human drafts.
- `server.rs`: framed `$/cancelRequest` cancels an individual `terminal.send`
  while it waits for a draft. Input that has started typing finishes; cancelling
  the request is not itself proof that no input was delivered.
- `status.rs`: root OSC 7501 state and turn transitions. A completed wait is
  not proof of a complete successful Agent reply.
- `platform/macos_bundle.rs` and repository-root `distribution/install.sh`: the
  independently signed macOS app bundle and installation ownership. The installer is
  a behavior reference; Hitty does not execute it to upgrade or restart a core.

The fixed distribution manifest is
`https://releases.herdr.dev/core/0.1.21/manifest.json`. Its SHA-256 values bind
installation to the reviewed platform archives. Downloaded runtime files retain
the upstream license and third-party notices, including the Windows ConPTY
notices and macOS bundle resources. These are separately installed runtime
assets, not new Cargo or CI-action version pins.

Hitty retains its own correctly routed Agent hooks, request correlation and
full-answer handling because hc does not return an Agent's complete reply.
Codex hook payloads were checked against `openai/codex` tag `rust-v0.172.0`
(revision `fc3036dba44468096953f0e832f3fecd3adc0228`) and the official Codex hook
documentation. Claude payloads follow its official hook documentation. These
references define interoperability; they do not upgrade the installed Agents.

## App/core workflow boundary (2026-12-03)

The upper-layer workflow follows `herdrdev/herdr-app` revision
`a020822f51e4c0d9834df0f1e37bf89bda53d435`, especially `src/SKILL.md` and
`src/hc.rs`: app layout discovery composes with core messaging rather than
implementing a second runtime. Core 0.1.21's `crates/herdr-core/src/SKILL.md`, `input.rs` and
`api/waiting.rs` define ordinary send/wait/read semantics. Herdr TUI v0.9.5
is an interaction and Windows Codex input-compatibility reference; no TUI
input-queue implementation is imported by this change. The core version,
source attribution and existing runtime ownership remain unchanged.
