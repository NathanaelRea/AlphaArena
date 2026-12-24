"""Extract visible card attributes and potion variables from the host catalog."""
import json
import sys
from pathlib import Path

types = "None Attack Skill Power Status Curse Quest".split()
rarities = "None Basic Common Uncommon Rare Ancient Curse Event Quest Status Token".split()
data = {}
for entry in json.loads(Path(sys.argv[1]).read_text())["entities"]:
    if entry["category"] == "CARD":
        data[entry["key"]] = [types.index(entry["type"]), rarities.index(entry["rarity"])]
    elif entry["category"] == "POTION":
        data[entry["key"]] = list(entry.get("vars", {}).values())
out = Path(__file__).resolve().parents[2] / "games/sts2/crates/sts2-serve/src/obs/tooltips.json"
out.write_text(json.dumps(data, sort_keys=True, separators=(",\n", ": ")) + "\n")
