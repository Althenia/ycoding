# Recall and memory contract fixes

## Fixed

- YAML frontmatter keys keep their loader types: a tagged `!!float`, `!!int` or `!!bool` key and a quoted key are no longer reported as duplicates of the plain key that parses to a different value.
- Memory search re-indexes a concept when a concept it links to or names in `superseded_by` appears or disappears. Before, a relationship that changed without a content change never reached the index.
- Implicit skill recall injects an exact match only for a tag. An exact match on a skill id or title alone abstains again unless BM25 also clears its floor.
- An on-disk recall index that cannot be opened no longer has the files in its directory deleted. Retrieval continues from the in-memory index.
- The internal memory reset refuses to start while a writer holds a repository collection lock.
