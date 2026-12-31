# MCP

The MCP server for this checker is [atto-tooling-mcp](https://github.com/atto-lang/atto-tooling-mcp.rs). It runs the `atto-borrow-check` program and passes on its answers, so an agent, a person and a CI job get the same result.

```sh
atto-tooling-mcp FACTS.json --borrow-checker /path/to/atto-borrow-check
```

The server relies on these parts of the program, which stay compatible within v1:

- `capabilities`: schema `atto-borrow-capabilities-v1`
- `check - --stdin-name PATH --format json`: schema `atto-borrow-check-v1`
- `verify-mir - --format json`: the same schema
- `history --format json`: schema `atto-borrow-history-v1`
