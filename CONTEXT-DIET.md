# Context diet — twenty-mcp-rs

Audit of tool outputs for LLM context size. Goal: agents get ids and labels first; full bodies only on purpose.

| Tool | Before | After | Agent guidance |
| --- | --- | --- | --- |
| `list_objects` | Summaries (singular/plural, labels, flags) | Unchanged — already lean | Start here; skip `include_system` unless needed |
| `describe_object` | All fields (+ options), truncated to output cap | Cap lowered to 50k chars | Call once per object type, then cache in the turn |
| `find_records` | Default limit 20, full records | Default **10**; optional **`compact`**; cap 50k | Prefer `compact: true` + `limit: 5` for search |
| `get_record` | Full record, truncated if huge | Cap 50k | Only after you have an id from find/list |
| `count_records` | `{count}` | Unchanged | Prefer over paging when you only need a number |

Write tools are intentionally absent (GET-only client).
