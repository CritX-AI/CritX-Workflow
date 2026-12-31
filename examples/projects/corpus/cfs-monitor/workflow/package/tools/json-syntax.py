"""Exercise a whole-input SARIF check on the fixture cell's selected JSON document."""
import json
import sys


def invalid_constant(value):
    raise ValueError(value)


results = []
try:
    json.loads(sys.stdin.buffer.read(), parse_constant=invalid_constant)
except (ValueError, UnicodeError, RecursionError):
    results.append({"ruleId": "syntax", "level": "error", "message": {"text": "Invalid JSON"},
                    "locations": [{"physicalLocation": {"artifactLocation": {"uri": "subject.json"}}}]})
print(json.dumps({"version": "2.1.0", "runs": [{"tool": {"driver": {"name": "json-syntax"}},
                  "invocations": [{"executionSuccessful": True}], "results": results}]}))
