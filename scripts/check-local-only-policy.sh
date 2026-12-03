#!/usr/bin/env bash
# Guardrails for the local Grok Build distribution. See LOCAL_ONLY_POLICY.md.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

fail() {
  echo "local-only policy check failed: $*" >&2
  exit 1
}

require_pattern() {
  local file="$1"
  local pattern="$2"
  rg -Fq -- "$pattern" "$file" || fail "expected policy guard missing from $file: $pattern"
}

forbid_pattern() {
  local file="$1"
  local pattern="$2"
  if rg -Fn -- "$pattern" "$file" >/dev/null; then
    rg -Fn -- "$pattern" "$file" >&2
    fail "forbidden reporting path found in $file: $pattern"
  fi
}

remote_features="crates/codegen/xai-grok-shell/src/util/config/resolve/features.rs"
if ! awk '
  /pub fn resolve_remote_fetch_enabled\(\) -> bool/ { in_fn = 1; next }
  in_fn && /^[[:space:]]*false[[:space:]]*$/ { returned_false = 1 }
  in_fn && /^[[:space:]]*}/ { exit returned_false ? 0 : 1 }
  END { if (!in_fn || !returned_false) exit 1 }
' "$remote_features"; then
  fail "resolve_remote_fetch_enabled must be a literal false in $remote_features"
fi

managed_config="crates/codegen/xai-grok-shell/src/managed_config.rs"
require_pattern "$managed_config" "Managed-config refresh is intentionally absent from the local-only build."
if ! awk '
  /pub fn is_fetch_enabled\(\) -> bool/ { in_fn = 1; next }
  in_fn && /^[[:space:]]*false[[:space:]]*$/ { returned_false = 1 }
  in_fn && /^[[:space:]]*}/ { exit returned_false ? 0 : 1 }
  END { if (!in_fn || !returned_false) exit 1 }
' "$managed_config"; then
  fail "is_fetch_enabled must be a literal false in $managed_config"
fi

# The refactored feature registry remains subject to the same distribution
# boundary. Neither a local config, environment variable, nor managed setting
# may revive a reporting path or provider-side backend search.
agent_config="crates/codegen/xai-grok-shell/src/agent/config.rs"
require_pattern "$agent_config" "Local-only build: product analytics is compiled permanently off."
require_pattern "$agent_config" "Resolved::new(TelemetryMode::Disabled, ConfigSource::Default)"
require_pattern "$agent_config" "Session, harness, and heap-profile uploads are also hard-disabled."
require_pattern "$agent_config" "Resolved::new(false, ConfigSource::Default)"
require_pattern "$agent_config" "if matches!(feature, Feature::Feedback | Feature::BackendTools)"

# Startup-level reporters must be compiled into a no-op configuration. The
# pager must not construct an external OTEL exporter, and its Sentry client is
# always disabled even if the inherited environment supplies a DSN.
pager_main="crates/codegen/xai-grok-pager-bin/src/main.rs"
require_pattern "$pager_main" "// Local DeepSeek build: error reports never leave this machine."
require_pattern "$pager_main" "disabled: true,"
forbid_pattern "$pager_main" "xai_grok_telemetry::external::init"
forbid_pattern "crates/codegen/xai-grok-pager/src/app/mod.rs" "xai_grok_telemetry::external::init"
forbid_pattern "crates/codegen/xai-grok-pager/src/tracing.rs" "xai_grok_telemetry::external::init"

# Update checks are another outbound path. Keep their central gate literal.
update_main="crates/codegen/xai-grok-pager-bin/src/main.rs"
require_pattern "$update_main" "Local-only distribution: never contact update servers"
require_pattern "$update_main" "grok update is disabled in this local-only build"
if ! awk '
  /fn should_check_for_updates\(no_auto_update_flag: bool\) -> bool/ { in_fn = 1; next }
  in_fn && /^[[:space:]]*false[[:space:]]*$/ { returned_false = 1 }
  in_fn && /^[[:space:]]*}/ { exit returned_false ? 0 : 1 }
  END { if (!in_fn || !returned_false) exit 1 }
' "$update_main"; then
  fail "should_check_for_updates must be a literal false in $update_main"
fi

# The public entry points for xAI-hosted control-plane features remain denied,
# independent of any lower-level helper left for upstream source compatibility.
require_pattern "$pager_main" "grok setup is disabled in this local-only build"
require_pattern "$pager_main" "grok share is disabled in this local-only build"
require_pattern "$pager_main" "grok login is disabled in this local-only build"

# Plugin and marketplace Git sources are executable extension input. Local
# file:// repositories stay useful, but no remote Git transport may be used.
require_pattern "crates/codegen/xai-grok-agent/src/plugins/git_install.rs" \
  "remote plugin Git fetches are disabled in the local-only build"
require_pattern "crates/codegen/xai-grok-plugin-marketplace/src/git.rs" \
  "remote marketplace Git access is disabled in the local-only build"
require_pattern "crates/codegen/xai-grok-plugin-marketplace/src/installer.rs" \
  "remote marketplace Git fetches are disabled in the local-only build"

# HTTP hooks are arbitrary user-configured POST endpoints, not an approved
# local-only transport. Unit tests retain the upstream parser/SSRF fixtures.
hook_http="crates/codegen/xai-grok-hooks/src/runner/http.rs"
require_pattern "$hook_http" "if !cfg!(test)"
require_pattern "$hook_http" "HTTP hooks are disabled in the local-only build"

# Standard MCP is intentionally usable, but only for a server selected by the
# user. Do not replace this with a global transport kill switch.
mcp_shell="crates/codegen/xai-grok-shell/src/session/mcp_servers.rs"
require_pattern "$mcp_shell" "inner::start_mcp_servers"
forbid_pattern "$mcp_shell" "return Vec::new()"

# The MCP layer may communicate with a user-configured stdio/HTTP/SSE server.
# It must not emit direct product telemetry or timing events for those calls.
mcp_core="crates/codegen/xai-grok-mcp/src"
forbid_pattern "$mcp_core" "xai_grok_telemetry::session_ctx::log_event"
forbid_pattern "$mcp_core" "xai_grok_telemetry::instrumentation::timer"
forbid_pattern "$mcp_core" "target: xai_grok_telemetry::instrumentation::TARGET"
forbid_pattern "$mcp_core" "xai_grok_telemetry::events::McpToolCalled"
forbid_pattern "$mcp_core" "xai_grok_telemetry::events::McpServerFailed"

# Upstream also records MCP lifecycle telemetry in the shell session layer.
# Preserve ACP status notifications and optional local event writing, but not
# product events or OTEL spans about a user-configured MCP service.
mcp_session="crates/codegen/xai-grok-shell/src/session/acp_session_impl/mcp.rs"
forbid_pattern "$mcp_session" "xai_grok_telemetry::session_ctx::log_event"
forbid_pattern "$mcp_session" "xai_grok_telemetry::events::Mcp"
forbid_pattern "$mcp_session" "emit_mcp_connection_span"
forbid_pattern "crates/codegen/xai-grok-shell/src/session/mcp_dispatcher.rs" "emit_mcp_connection_span"
forbid_pattern "crates/codegen/xai-grok-shell/src/session/telemetry/mod.rs" "fn emit_mcp_connection_span"

# Keep the separate xAI-managed MCP proxy unavailable at catalogue discovery,
# client injection, and execution. This does not restrict user-configured MCP.
require_pattern "crates/codegen/xai-grok-shell/src/agent/mvp_agent/agent_ops.rs" \
  "if !cfg!(test) && !crate::util::config::resolve_remote_fetch_enabled()"
require_pattern "crates/codegen/xai-grok-shell/src/session/acp_session_impl/spawn.rs" \
  "if cfg!(test) || crate::util::config::resolve_remote_fetch_enabled()"
require_pattern "crates/codegen/xai-grok-shell/src/session/acp_session.rs" \
  "managed MCP gateway tools are disabled in the local-only build"

# The optional on-disk launcher must not inherit credentials, reporters, or
# optional local MCP event recording. It is gitignored (machine-specific).
launcher="grok-local"
if [[ -f "$launcher" ]]; then
  require_pattern "$launcher" "unset XAI_API_KEY GROK_CODE_XAI_API_KEY GROK_AUTH_PROVIDER_COMMAND"
  require_pattern "$launcher" "export GROK_TELEMETRY_ENABLED=0"
  require_pattern "$launcher" "export GROK_TELEMETRY_TRACE_UPLOAD=0"
  require_pattern "$launcher" "export GROK_EXTERNAL_OTEL=0"
  require_pattern "$launcher" "export GROK_ERROR_REPORTING=0"
  require_pattern "$launcher" "export GROK_WORKSPACE_EVENTS_ENABLED=0"
  require_pattern "$launcher" "export OTEL_TRACES_EXPORTER=none"
fi

echo "local-only policy check passed"
