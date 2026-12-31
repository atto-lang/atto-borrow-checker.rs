# MCP

The MCP server for this checker is [atto-tooling-mcp](https://github.com/atto-lang/atto-tooling-mcp.rs). It runs the `atto-borrow-check` program and passes on its answers, so an agent, a person and a CI job get the same result.

```sh
atto-tooling-mcp --borrow-checker /path/to/atto-borrow-check --borrow-db runs.db
```

It offers `check_borrow_source`, `verify_borrow_mir` and `explain_borrow_code`. With `--borrow-db` it also records each check under the label `mcp` and offers `list_borrow_runs`; `atto-borrow-check serve --db runs.db` shows the same runs.

The server relies on these parts of the program, which stay compatible within v1:

- `capabilities`: schema `atto-borrow-capabilities-v1`, including `diagnostics`
- `check - --stdin-name=PATH --format=json`: schema `atto-borrow-check-v1`
- `verify-mir - --format=json`: the same schema
- `history --db FILE --limit=N --format=json`: schema `atto-borrow-history-v1`
- Exit status 0 or 1 for an answer and 2 for a failure, with the reason on standard error
