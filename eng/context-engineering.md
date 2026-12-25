# Context engineering

Design Neha around Bot intelligence ([Vision](../specs/VISION.md)). Prefer letting a capable Model reason over encoding brittle procedures in code.

- **Code owns hard boundaries.** Security, authority, secrets, isolation, durable state, and context limits stay in code, never in prompt prose.
- **Code supplies deterministic leverage.** Build thin primitives where spending tokens is slow, costly, or error-prone—exact search, aggregation, pre-filtering, and targeted edits—rather than patching missing tools with prompt rules.
- **Bots and Skills own judgment.** Leave orchestration, routing, synthesis, and driving specialist tools to the Bot, Skills, and existing primitives rather than rigid workflows or fine-grained tool sprawl.
- **Prefer pull over push.** Start with minimal context, explicit discovery, and bounded outputs with pointers and useful locality; judge every cut by total work, not first-turn tokens alone.
- **Own every fact once.** Put a tool's contract on its schema, keep prefixes cache-stable, keep live state deterministic rather than summarized, and keep all Model-visible context reconstructable from the Record.
