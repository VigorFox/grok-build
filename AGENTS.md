# Local distribution guardrails

Before changing this fork or merging upstream, read
[`LOCAL_ONLY_POLICY.md`](LOCAL_ONLY_POLICY.md) in full and run
`bash scripts/check-local-only-policy.sh` before handing off a build.

Keep user-configured stdio/HTTP/SSE MCP enabled. Do not re-enable the
xAI-managed MCP gateway or any telemetry, reporting, upload, hosted-model,
authentication, update, sharing, or remote plugin-download path without the
user's explicit approval and a matching policy/test update.
