# Experience evidence validation

## Fixed

- Recording an experience now rejects any evidence source that has no resource, even when another source is valid. Before, the check read only the sources that parsing kept, so an entry without a resource was silently dropped from validation.
