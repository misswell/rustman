# Postman JavaScript fixtures

These scripts pin the supported Postman JavaScript surface. They are consumed
by `rustman-postman-js` and service integration tests. Hostile fixtures are
intended only for bounded-runtime tests.

- `variables.js` covers scoped reads and writes.
- `promise-async.js` covers Promise, `then` and `async`/`await`.
- `async-test.js` covers Promise-returning `pm.test` callbacks.
- `send-request.js` uses the host's `NESTED_URL` placeholder.
- `cookies.js` covers origin-scoped Cookie reads, writes and the Cookie Jar.
- `hostile-loop.js`, `hostile-memory.js` and `hostile-recursion.js` must
  terminate through the runtime deadline, heap or stack limits.
