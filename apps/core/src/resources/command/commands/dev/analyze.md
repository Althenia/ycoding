---
description: Explain a result or trace who a change affects without edits.
---

# Explain a result or trace the impact of a change

Read the supplied inputs without changing the target. Prevent generated files and caches before executing a check (`python3 -B` for Python). Verify the tree afterward. Requirements establish intent, code and configuration show possible behavior, and observations establish what happened.

- **Failure:** State the input, expected output and actual output. Trace that input through the loaded version to the first unexpected result. Use a read-only check to distinguish plausible causes.
- **Impact:** Compare current and proposed contracts. Start with the example, if any, then trace every affected caller through normal and failure paths. Separate evidence for one path from claims about the whole system. Identify which effects are unavoidable and which depend on conditions.

After interruption, reconcile receipts and current state with the latest corrections. A local artifact alone cannot prove external delivery. Name the destination check required before retrying each uncertain effect. Never replay confirmed effects or touch deferred work. Describe next actions without performing them.

Lead with the answer and the locations that establish it. Distinguish facts, inferences, risks and material unknowns within the requested or default format. Omit unsolicited plans and verdicts.

$ARGUMENTS
