"""Build a synthetic snapshot update for review. No network or credentials."""
import argparse
import json
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--model", required=True)
args = parser.parse_args()
data = json.loads(Path(__file__).with_name("context.json").read_text())
data["manual"] = data["config"]["automatic"] = False
data["config"]["profile"]["window_tokens"] = 4096
summary = data["config"]["summary"]
summary["profile"]["model"] = args.model
summary["retries"] = 0
print(json.dumps(data))
