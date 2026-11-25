#!/usr/bin/env python3
"""Create or update the Cloudflare 301 from the docs root to the book.

GitHub Pages cannot emit an HTTP redirect, so the published site relies on a
Cloudflare Single Redirect rule for the exact root path. The generated
``docs/site/index.html`` carries a client-side fallback for browsers.

Set ``CLOUDFLARE_API_TOKEN`` with *Zone > Single Redirect > Edit* permission and
``CLOUDFLARE_ZONE_ID`` for ``predsync.tgodfrey.com``, then run::

    pixi run docs-cloudflare-redirect

Use ``--dry-run`` to print the rule payload without calling the API.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request
from typing import Any

API = "https://api.cloudflare.com/client/v4"
PHASE = "http_request_dynamic_redirect"
RULE_REF = "predsync_root_to_book"
EXPRESSION = (
    'http.host eq "predsync.tgodfrey.com" and http.request.uri.path eq "/"'
)
TARGET = "https://predsync.tgodfrey.com/book/index.html"

RULE: dict[str, Any] = {
    "ref": RULE_REF,
    "expression": EXPRESSION,
    "description": "Redirect the docs root to the mdBook",
    "action": "redirect",
    "action_parameters": {
        "from_value": {
            "target_url": {"value": TARGET},
            "status_code": 301,
            "preserve_query_string": False,
        }
    },
    "enabled": True,
}

# Fields accepted when writing a ruleset rule; metadata such as `id`, `version`
# and `last_updated` is returned by Cloudflare but must not be sent back.
WRITABLE_RULE_FIELDS = {
    "ref",
    "expression",
    "description",
    "action",
    "action_parameters",
    "enabled",
    "logging",
    "priority",
}


def api(
    method: str, path: str, token: str, payload: dict[str, Any] | None = None
) -> dict[str, Any] | None:
    """Call the Cloudflare API, returning ``None`` for a missing ruleset."""
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    request = urllib.request.Request(
        f"{API}{path}",
        data=data,
        method=method,
        headers={
            "Authorization": f"Bearer {token}",
            "Accept": "application/json",
            "Content-Type": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(request) as response:
            result: dict[str, Any] = json.load(response)
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return None
        details = error.read().decode("utf-8", errors="replace")
        raise SystemExit(
            f"Cloudflare API {method} {path} failed ({error.code}): {details}"
        ) from error

    if not result.get("success", False):
        raise SystemExit(f"Cloudflare API {method} {path} failed: {result}")
    return result


def writable_rule(rule: dict[str, Any]) -> dict[str, Any]:
    """Strip server-owned fields from an existing rule before rewriting it."""
    return {key: value for key, value in rule.items() if key in WRITABLE_RULE_FIELDS}


def configure(token: str, zone: str) -> None:
    """Create or update the redirect rule in the phase entry point ruleset."""
    path = f"/zones/{zone}/rulesets/phases/{PHASE}/entrypoint"
    existing = api("GET", path, token)

    if existing is None:
        created = api(
            "POST",
            f"/zones/{zone}/rulesets",
            token,
            {
                "name": "Documentation redirect rules",
                "kind": "zone",
                "phase": PHASE,
                "rules": [RULE],
            },
        )
        assert created is not None
        print(f"created redirect ruleset {created['result']['id']}")
        return

    ruleset = existing["result"]
    rules = [writable_rule(rule) for rule in ruleset.get("rules", [])]
    for index, rule in enumerate(rules):
        if rule.get("ref") == RULE_REF or rule.get("expression") == EXPRESSION:
            rules[index] = RULE
            break
    else:
        rules.append(RULE)

    updated = api(
        "PUT",
        f"/zones/{zone}/rulesets/{ruleset['id']}",
        token,
        {"rules": rules},
    )
    assert updated is not None
    print(
        f"updated redirect rule in ruleset {ruleset['id']} "
        f"(version {updated['result']['version']})"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="print the rule payload without calling Cloudflare",
    )
    args = parser.parse_args()

    if args.dry_run:
        print(json.dumps(RULE, indent=2))
        return 0

    token = os.environ.get("CLOUDFLARE_API_TOKEN")
    zone = os.environ.get("CLOUDFLARE_ZONE_ID")
    if not token or not zone:
        print(
            "CLOUDFLARE_API_TOKEN and CLOUDFLARE_ZONE_ID must be set "
            "(use --dry-run to preview the rule)",
            file=sys.stderr,
        )
        return 2

    configure(token, zone)
    return 0


if __name__ == "__main__":
    sys.exit(main())
