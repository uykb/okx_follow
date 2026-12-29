# Envelope-encrypted per-user credentials with external MASTER_ENCRYPTION_KEY

All per-user exchange API credentials and webhook secrets are encrypted at rest in SQLite using authenticated encryption (AES-256-GCM) keyed by a dedicated `MASTER_ENCRYPTION_KEY` environment variable kept strictly outside both SQLite and the **Boot Bundle** (`SENTINEL_BOOT`), superseding the plaintext storage assumption of ADR 0004 (now removed). Because **Members** bind their own live trading keys into a shared database and R2 snapshot, keeping encryption key material separate from R2 credentials prevents a single backup or database leak from exposing all users' exchange funds.

## Considered Options

- **Plaintext JSON in `runtime_configs` (former ADR 0004)**: dropped because multi-user real-money credentials in one shared SQLite/R2 object would expose every **Member**'s exchange funds if the database or R2 bucket were leaked.
- **Bundling `MASTER_ENCRYPTION_KEY` inside `SENTINEL_BOOT`**: dropped because a single leaked **Boot Bundle** would simultaneously grant R2 read access and decrypt every stored secret.
- **External KMS / Vault service**: dropped as disproportionate operational overhead for a 2–20 user self-hosted single-process deployment.

## Consequences

- **Two-variable production deployment**: production deployments carry both `SENTINEL_BOOT` (R2 coordinates) and `MASTER_ENCRYPTION_KEY` (secret encryption key), and both must be preserved when migrating hosts.
- **Fail-closed startup verification**: the database stores a non-secret key-check token; if `MASTER_ENCRYPTION_KEY` is missing or fails verification against an existing encrypted database, the backend refuses to start rather than wiping secrets or overwriting R2.
- **In-place legacy upgrade**: on first startup against an upgraded single-user database, migration encrypts existing plaintext exchange credentials under the **Instance Owner**, erases plaintext copies, and triggers an immediate R2 sync.
- **Strict API masking**: secrets are never returned in plaintext to any caller—including the **Instance Owner**—and blank fields on update preserve stored ciphertext.
