"""Exercise HA integration entry point with synthetic registries and no network."""
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace as NS, ModuleType
from unittest.mock import patch
import importlib.util
import sys
import unittest

SOURCE = Path(__file__).resolve().parents[2] / "deploy/home_assistant/custom_components/mijia_geek_reader"


def entry():
    stub = {k: ModuleType(k) for k in (
        "homeassistant", "homeassistant.helpers", "homeassistant.const", "homeassistant.components",
        "homeassistant.components.http")}
    stub["homeassistant.const"].EVENT_HOMEASSISTANT_STOP = "stop"
    stub["homeassistant.components.http"].HomeAssistantView = object
    stub["homeassistant.helpers"].device_registry = NS(async_get=lambda h: h.devices)
    stub["homeassistant.helpers"].entity_registry = NS(async_get=lambda h: h.entities)
    spec = importlib.util.spec_from_file_location("mock_ha_reader", SOURCE/"__init__.py",
                                                  submodule_search_locations=[str(SOURCE)])
    module = importlib.util.module_from_spec(spec)
    stub[spec.name] = module
    with patch.dict(sys.modules, stub):
        spec.loader.exec_module(module)
    return module


class Mapping(unittest.TestCase):
    def setUp(self):
        self.module = entry()
        self.device = NS(id="lamp", disabled_by=None, identifiers=[("xiaomi_home", "cn_1234")])
        extra = NS(id="other", disabled_by=None, identifiers=[("other", "multi", "part"), ("x",)])
        item = NS(device_id="lamp", entity_id="switch.a", platform="xiaomi_home",
                  disabled_by=None, unique_id="xiaomi_home.test_cn_1234_demo_on_p_2_1")
        self.entities = {"one":item}
        self.state = NS(state="off",last_updated=datetime.now(timezone.utc))
        self.hass = NS(devices=NS(devices={"extra":extra,"lamp":self.device}),
                       entities=NS(entities=self.entities),
                       states=NS(get=lambda k:self.state if k=="switch.a" else None))

    def test_unknown_identifier_arities_do_not_break_cache(self):
        resolve = self.module.Entities(self.hass)
        self.assertEqual(resolve("1234", None, None), 1)
        self.assertIs(resolve("1234", 2, 1)["value"], False)
        self.assertIsNone(resolve("1234", 2, 2))
        self.state.state = "unavailable"
        self.assertIsNone(resolve("1234", 2, 1))

    def test_duplicate_port_and_wrong_integration_are_ignored(self):
        self.entities["two"] = self.entities["one"]
        self.assertIsNone(self.module.Entities(self.hass)("1234", 2, 1))
        self.entities["one"].platform = "other"
        self.assertIsNone(self.module.Entities(self.hass)("1234", 2, 1))


if __name__=="__main__":
    unittest.main()
