# Local-only distribution policy

This fork is a local distribution, not a client for xAI-hosted Grok services.
Every upstream merge must preserve this policy. A routine merge never has
authority to expand the outbound network surface or to restore reporting.

## Network boundary

Allowed traffic is limited to:

- the local oMLX OpenAI-compatible model API on `127.0.0.1:2340`;
- the loopback SearXNG bridge used by `web_search`, plus source pages selected
  by the explicit web-research flow; and
- a command or HTTP/SSE endpoint that the user explicitly configured as an
  MCP server.

An HTTP MCP server receives its own tool requests and any headers the user
configured. That is intentional: only connect MCP services you trust. MCP
OAuth credentials are for the configured MCP service; Grok/xAI credentials
must never be injected into that connection.

## Prohibited outbound paths

Do not restore, add, or conditionally enable any of the following:

- product analytics, Mixpanel, OpenTelemetry export, Sentry, crash/error
  uploads, session/harness/trace/heap-profile uploads, or feedback submission;
- HTTP hook delivery, which can POST tool arguments or session metadata to an
  arbitrary configured endpoint;
- xAI authentication, hosted model/settings catalog fetches, managed-config
  sync, subscription polling, update checks, session sharing, or the
  first-party WebSocket relay;
- the xAI-managed MCP gateway, including tool catalogue discovery, gateway
  client injection, and forwarding tool arguments to its proxy; or
- remote marketplace/plugin Git downloads.

Environment variables, user configuration, managed configuration, and stale
credentials must not be able to undo these code-level restrictions. The
remote-fetch decision remains a literal `false` in production code.

## MCP policy

Keep ordinary user-configured stdio, HTTP, and SSE MCP transports enabled.
Do not solve privacy concerns by globally disabling MCP. Instead, preserve the
managed-gateway deny gates and remove any direct MCP telemetry/reporting calls,
including lifecycle events and OTEL spans implemented in the shell session
layer as well as calls made by the MCP crate itself.
Optional local diagnostics are not network reporting; `grok-local` nevertheless
sets `GROK_WORKSPACE_EVENTS_ENABLED=0` so MCP metadata is not recorded unless a
future explicitly approved change revises this policy.

The generic feature registry is also a policy boundary: `Feedback` and
provider-side `BackendTools` must resolve to disabled in production. This does
not disable the local web-search bridge or user-configured MCP servers.

## Required upstream-merge procedure

1. Merge upstream without committing the result and review every conflict or
   hunk touching authentication, networking, telemetry, updates, tools, MCP,
   or launchers.
2. Run `bash scripts/check-local-only-policy.sh`. It must pass before a build.
3. Run `cargo fmt --all --check`, the focused privacy/MCP tests, and
   `./build-local.sh`. The local build script runs the policy check again.
4. Review the resulting diff specifically for new HTTP/WebSocket clients,
   exporters, upload queues, environment-controlled escape hatches, and
   `xai_grok_telemetry` calls in the MCP crate.
5. Update this document and the automated check in the same change whenever a
   legitimate, user-approved network surface is added.

Changing this policy requires explicit user approval that identifies the new
destination, data category, and opt-in mechanism. An upstream change alone is
not approval.
