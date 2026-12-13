# Postman migration

Choose **Import → From a file** to import a Postman v2.0 or v2.1 collection or a standalone Postman environment JSON file. The import report shows counts, preserved scripts and examples, file fields that need a local attachment, and compatibility warnings. The report uses the counts from the source file. The desktop status also shows how many environments were added.

For the CLI, pass the collection and an optional standalone environment file:

```sh
rustman-cli run api.postman_collection.json --env-file staging.postman_environment.json
```

`--var` overrides the selected environment. Its values override imported collection defaults. `--env` selects a saved environment and is mutually exclusive with `--env-file`. Import reports go to stderr, including when stdout carries `--json` results. The existing MCP tool `import_postman_collection` also accepts either document and returns the same report with its saved-object counts.

## Preserved data

- Collection, folder and request events stay at their original scope. Scripts remain inert. An imported JavaScript event does not become a Rustman pre-request or test script.
- Request descriptions, saved response examples, external metadata and original values for URL path variables, disabled rows and file references survive local save and reopen. Postman export reuses an original request field while its editable value still matches the import. Editing a field in Rustman causes the export to use the edited field.
- Collection and folder auth are applied from the current collection tree when a request is sent. A private export retains the inheritance structure where it still matches the saved request. Unsupported auth and methods retain the original Postman data for export and produce a warning about the send behavior.
- Postman collection variables stay in the collection's preserved document and resolve from Collection scope. A collection import does not create or activate a same-named Environment. Standalone environment files remain a separate import and resolve from Environment scope.

## Export and sharing

Use **Include secrets** only for a private handoff or backup that needs the original Postman metadata. Scripts, examples, descriptions, variable values and original request fields can contain credentials. Default exports and Git working trees leave this data in the local workspace. MCP can include it only in full-access mode with `include_secrets: true`.

The SQLite migration adds optional metadata for collections, folders and environment secrets. Existing data opens with its original contents. Builds that recognize an older schema version open a migrated workspace read-only.

## Current execution limits

- JavaScript events, response examples and request descriptions are preserved locally and can be viewed and edited through the request's private Postman metadata. Scripts remain inert until the native JavaScript host is implemented.
- Digest imports the username and password and uses the server’s challenge to select the algorithm and nonce. The import report identifies extra Postman Digest settings. Unsupported authentication types and HTTP methods also appear in the report.
- NTLM imports the username, password and domain, survives native storage and exports back as Postman `ntlm` auth. Default exports omit the literal password.
- Raw `xml` and `html` body languages survive import and export instead of being collapsed into plain text. They keep their editor syntax and implied request Content-Type.
- Imported file fields contain paths only. Select the local file in the body editor before sending. A field with multiple source paths preserves the array for export and exposes its first path to the current editor.
- Collection variables are read from the preserved original document at Collection scope. Environment values override matching names, missing Environment names fall back to Collection, and disabled or `type: secret` rows retain their Postman semantics. Scripts that mutate collection or global scopes still need the JavaScript host planned for M7.

Regression coverage includes the nested [migration fixture](../tests/fixtures/postman/migration.postman_collection.json), the independent environment fixture, local CLI wire tests, SQLite reopen, and replica-safe Git and MCP redaction checks. The [Postman collection reference](https://learning.postman.com/api-docs/api-reference/collections/create-collection) describes the source format.
