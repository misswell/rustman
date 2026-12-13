# Architecture decisions

[Encrypted Cookie Jar storage](ADR-COOKIE-STORAGE.md) records the versioned
AES-256-GCM envelope, OS credential-store key and one-time legacy migration.
[Postman JavaScript runtime](ADR-JAVASCRIPT-RUNTIME.md) records the QuickJS
choice, host API boundary and remaining process-isolation work.

## Preserve original Postman fields alongside runnable request data

Rustman stores original Postman metadata with the collection, folder and request that owns it. The live request continues to use Rustman's existing body, variable and authentication models. Importers copy supported data into those models. Private exports reuse original Postman fields when the editable request still matches, and use the edited values when it has changed.

Request metadata uses an optional field in the existing JSON. SQLite migration 6 adds nullable columns for collection and folder metadata. Older records still decode. Builds that predate version 6 open the migrated workspace read-only. Golden fixtures pin the old schema and verify the upgrade.

The original data can hold credentials in arbitrary text. Default exports, Git and MCP output omit it. Git updates associate local migration data by stable identifiers. Explicit private exports include the original data and compatible credential fields. Postman event scripts run only through the bounded Postman JavaScript host and its explicit `pm` surface.

## Retain explicit multipart encoding

Postman distinguishes multipart forms from URL-encoded fields even when the multipart contains only text. Rustman persists this distinction for imported requests and carries it through the shared resolver, transport and exporter. Existing saved forms retain the encoding behavior of earlier builds.
