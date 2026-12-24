---
description: Create an offline HTML gallery of clickable variants.
---

# Deliver an offline gallery of clickable variants

Use $proteus for the gallery.

1. **Isolate the gallery.** Create a fresh directory outside production, preferably outside the checkout. For repository output, check for conflicts with existing files and production inputs. Run required safety checks before writing and again before delivery. Never replace a gallery, modify production, stage or commit.
2. **Make variants comparable.** Define each journey's expected result before building. Keep tasks, inputs, content and starting states equivalent. Vary meaningful layout, interaction or visual choices. Provide reset and a way back. Link every variant from one entry page that states the decision criteria.
3. **Keep it self-contained.** Bundle authorized assets and fonts locally or use system fonts. Use synthetic or authorized content. Label simulated data and transitions. No tracking, remote dependencies or external services.
4. **Verify the delivered copy offline.** If needed, serve only the gallery on loopback. Check links, assets, errors and network requests. Inspect large and small renders in relevant themes. Test every variant against the expected journeys. Exercise keyboard focus, overlays, validation, recovery, back and reset. Repair failures and recheck.
5. **Deliver.** Link the offline entry page where accessible. Give the entry path, opening instructions and, if served, the local-only URL and start/stop commands. Summarize checks and gaps by variant, view, size, theme and state. Distinguish unverified rendering from delivery. Recommend one variant and explain why.

$ARGUMENTS
