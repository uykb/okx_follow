# Live-only execution, order prefix isolation, and three-tier plugins

The backend runs exclusively live trading (paper-trading paths were removed) with strict order client-ID prefix isolation: copy-trade orders use `okx_` and Martingale grid orders use `martin_`. Capabilities are organized into a three-tier `PluginRegistry` (`core` always-on, domain-embedded sheets, and optional `extension` modules) stored in `runtime_configs["plugins.registry"]` without extra tables.

## Considered Options

- **Maintain parallel paper/live code paths**: dropped because divergent execution branches hid live-only bugs and doubled maintenance.
- **Allow disabling core collectors or risk monitors via plugin toggles**: dropped after accidental toggle states could silently drop positions or local TP/SL checks.

## Consequences

- Cancellation sweeps and exchange-aware orphan reconciliation filter strictly by prefix and symbol so Martingale and copy-trade orders never cancel each other.
- `PUT /api/v1/plugins/:id` rejects attempts to disable `core` plugins; non-core extensions render through the shared `<PluginSchemaForm />`.
