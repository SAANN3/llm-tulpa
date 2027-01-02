"""Scripted e2e scenario modules, loaded in deterministic registration order."""

from . import harness

# Order matters: `blueprints_nodes` expects the Python hello-world plugin installed by `plugins_examples`.
MODULES = (
    "turns",
    "compaction",
    "events",
    "memory",
    "skills",
    "plugins_runtime",
    "plugins_examples",
    "blueprints_nodes",
    "blueprints_flow",
)


def load_all():
    import importlib

    for name in MODULES:
        importlib.import_module(f"{__name__}.{name}")
    return harness.SCENARIOS
