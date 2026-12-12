---
id: destructive-sql
enabled: true
decision: ask
actions:
  - shell
resources:
  - "*drop table*"
  - "*DROP TABLE*"
  - "*drop database*"
  - "*DROP DATABASE*"
  - "*drop schema*"
  - "*DROP SCHEMA*"
  - "*truncate *"
  - "*TRUNCATE *"
  - "*delete from*"
  - "*DELETE FROM*"
reason: Destructive SQL statement
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not SQL. Matching is
case-sensitive on macOS and Linux, so only the lowercase and uppercase spellings listed here match,
and a command that only mentions a statement, such as a search pattern, matches too.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
