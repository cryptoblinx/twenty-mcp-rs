# Open-source readiness — twenty-mcp-rs

**Status:** ready to publish as a public git repo after you create the remote. Do not push secrets.

## Sanitize checklist

- [x] No API keys in source (env only: `TWENTY_API_URL`, `TWENTY_API_KEY`)
- [x] README uses placeholders in the Cursor snippet
- [x] `Config` / errors redact the key
- [x] Dual license MIT OR Apache-2.0
- [x] Live smoke is `#[ignore]` and prints aggregates only
- [ ] Replace `repository = "https://github.com/OWNER/twenty-mcp-rs"` in `Cargo.toml` with the real URL
- [ ] `git remote add` + push only when you approve

## Suggested first public commit

```
git init
git add .
git commit -m "Initial read-only Twenty CRM MCP server (Rust)"
```

Do not commit `.env` or workspace keys from your secrets directory.
