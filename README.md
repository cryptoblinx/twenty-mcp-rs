# twenty-mcp-rs

![twenty-mcp-rs cover](assets/cover.jpg)

Read-only MCP server for one [Twenty CRM](https://github.com/twentyhq/twenty) workspace. It speaks MCP over stdio and only issues `GET` requests to Twenty's REST API, so it cannot create, update or delete records no matter what the API key itself allows. Redirects are not followed, and the API key is redacted from errors and logs.

## Configure

| Variable | Required | Meaning |
| --- | --- | --- |
| `TWENTY_API_URL` | yes | Workspace origin, for example `http://127.0.0.1:3000`. No user, password, query or fragment. |
| `TWENTY_API_KEY` | yes | Bearer key. Never put it in a file that gets committed. |
| `TWENTY_TIMEOUT_SECS` | no | 1–600, default 15. |
| `RAFT_SENSITIVITY_CEILING` | no | `public` \| `internal` (default) \| `restricted`. See below. |

### Sensitivity field map

Honors Agent Raft [`RAFT_SENSITIVITY_CEILING`](https://github.com/cryptoblinx/agent-raft/blob/master/SECURITY.md) on `find_records` / `get_record`:

| Ceiling | Behavior |
| --- | --- |
| `public` | **Omit** email/phone-like keys (`emails`, `primaryEmail`, `phones`, …) from LLM-facing JSON; short `note` when withheld |
| `internal` / `restricted` | No contact-field omit (still GET-only + output caps) |

Cursor, with placeholders (replace them; do not paste a real key into the repo):

```json
{
  "mcpServers": {
    "twenty": {
      "command": "twenty-mcp-rs",
      "env": {
        "TWENTY_API_URL": "http://127.0.0.1:3000",
        "TWENTY_API_KEY": "<workspace-api-key>",
        "RAFT_SENSITIVITY_CEILING": "public"
      }
    }
  }
}
```

## Tools

`list_objects`, `describe_object`, `find_records`, `get_record`, `count_records`. System objects stay hidden unless `include_system` is set. `find_records` pages with `limit` (1–60, default 10) and `cursor`, and accepts Twenty's filter syntax (`name[ilike]:"%acme%"`). `depth` is 0 or 1. Pass `compact: true` to keep only id and label-like fields (use `get_record` for the full body).

## Tests

```
cargo test
cargo clippy --all-targets -- -D warnings
```

`live_smoke` is ignored. It talks to a real Twenty and prints only counts, never records or the key:

```
cargo test -- --ignored live_smoke
```
