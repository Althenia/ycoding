---
description: Design a component boundary and its failure behavior without implementation.
---

# Define the caller’s contract

Use $system-architecture-design for boundaries and trade-offs. Work read-only. Return the design in chat unless asked to save it. Don't implement it.

1. Identify the caller, missing operation and behavior to preserve. Separate current behavior from the proposal. Prefer extending a suitable interface. Justify alternatives and new boundaries.
2. Define the interface, inputs, preconditions and permitted actors. Specify validation, isolation, resource limits, observable success, errors, retry conditions and forbidden effects.
3. For shared state, define ownership, consistency, concurrency, duplicate prevention and recovery. For affected clients or data, cover compatibility, migration order, rollback and retirement conditions.
4. Write one coherent suite of black-box scenarios. Use one scenario per guarantee, with concrete inputs and the expected outputs the consumer observes.

Resolve open questions yourself. Choose the simplest design that passes those scenarios without speculative layers or options. Give the design, material risks and checks. Diagram dependencies only if useful.

$ARGUMENTS
