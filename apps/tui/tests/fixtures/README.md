# Native TUI reference fixtures

The native tests read these files directly. A panel records a terminal rectangle, its visible text, and the foreground, background and emphasis of each run of cells. The catalog TSVs preserve empty fields. The Usage cases pair each input JSON file with its expected panel.

The historical fixture captures came from commit `d8d9369a5d3df50c578f174ecfd4cd9d25e43d43`. All 42 previously tracked files reproduced byte for byte in an isolated run against that revision. The native suite opened 427 fixture files. The review branch retains those inputs.

Four captures use explicit readiness conditions. The agent dialog, filtered dialog and arrow-down selection were captured after selecting the named Switch agent command and observing the dialog title. The completed-todo rail was captured after the synthetic MCP service summary appeared.

Sixty-one native display snapshots also cover intentional changes since the historical renderer. They use provider-qualified model names, disclosure indicators for exploration and skill activities, and the completion status on a loaded skill. Each affected text row and its cell styles are checked by the native comparison. The review evidence records the old and new rows.
