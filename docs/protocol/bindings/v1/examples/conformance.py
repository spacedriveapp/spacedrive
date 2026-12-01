#!/usr/bin/env python3
"""A minimal binding protocol client, written from docs/protocol/bindings/v1.mdx.

It uses only the Python standard library and talks to the daemon the way any
harness would: one TCP connection per call, the auth line first, then one
request line, then one response line.

Usage:
    SD_CLIENT_TOKEN_FILE=~/.config/my-harness/spacedrive.token \
        python3 conformance.py [--data-dir DIR] [--addr HOST:PORT]

It exits 0 when every check passes and prints one line per check.
"""

import argparse
import json
import os
import socket
import sys
import uuid

PROTOCOL_VERSION = 1
KNOWN_CODES = (
    "unavailable",
    "client_required",
    "client_revoked",
    "forbidden",
    "consent_required",
    "consent_denied",
    "consent_busy",
    "unsupported_version",
)


def read_secret(data_dir):
    # The secret changes every time the daemon starts, so read it per call.
    with open(os.path.join(data_dir, "rpc.secret"), encoding="utf-8") as f:
        return f.read().strip()


def read_credential():
    path = os.environ.get("SD_CLIENT_TOKEN_FILE")
    if not path:
        return None
    with open(os.path.expanduser(path), encoding="utf-8") as f:
        return f.read().strip()


def call(addr, data_dir, credential, kind, name, payload):
    """Send one request on a fresh connection and return the response line."""
    secret = read_secret(data_dir)
    auth = secret if credential is None else {"secret": secret, "client": credential}
    method = "query:" + name if kind == "Query" else "action:" + name + ".input"
    request = {kind: {"method": method, "library_id": None, "payload": payload}}
    host, port = addr.rsplit(":", 1)
    with socket.create_connection((host, int(port)), timeout=30) as conn:
        conn.sendall((json.dumps({"auth": auth}) + "\n").encode())
        conn.sendall((json.dumps(request) + "\n").encode())
        reader = conn.makefile("r", encoding="utf-8")
        return json.loads(reader.readline())


def error_code(response):
    """The stable code inside an error response, or "internal"."""
    failure = response.get("Error")
    if failure is None:
        return None
    text = json.dumps(failure)
    for code in KNOWN_CODES:
        if code + ":" in text:
            return code
    return "internal"


def check(label, condition, detail):
    print(("ok   " if condition else "FAIL ") + label)
    if not condition:
        print("     " + json.dumps(detail), file=sys.stderr)
    return condition


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", default=os.path.expanduser("~/.spacedrive"))
    parser.add_argument("--addr", default="127.0.0.1:6969")
    args = parser.parse_args()

    credential = read_credential()
    if credential is None:
        print("set SD_CLIENT_TOKEN_FILE to the file holding the sdc_ credential", file=sys.stderr)
        return 2

    passed = True

    answer = call(args.addr, args.data_dir, credential, "Query", "bindings.protocol", {})
    info = answer.get("JsonOk", {})
    passed &= check(
        "bindings.protocol speaks version 1",
        info.get("min_supported", 0) <= PROTOCOL_VERSION <= info.get("protocol_version", 0),
        answer,
    )
    passed &= check(
        "features is a list of names",
        isinstance(info.get("features"), list),
        answer,
    )

    answer = call(
        args.addr,
        args.data_dir,
        credential,
        "Query",
        "bindings.protocol",
        {"protocol_version": PROTOCOL_VERSION + 1},
    )
    passed &= check(
        "a newer major version is refused",
        error_code(answer) == "unsupported_version",
        answer,
    )

    answer = call(args.addr, args.data_dir, credential, "Query", "clients.whoami", {})
    me = answer.get("JsonOk", {})
    passed &= check(
        "clients.whoami names this client",
        bool(me.get("name")) and me.get("revoked") is False,
        answer,
    )

    answer = call(
        args.addr,
        args.data_dir,
        credential,
        "Query",
        "clients.prompts.get",
        {"prompt_id": str(uuid.uuid4())},
    )
    passed &= check("an unknown prompt is an error", "Error" in answer, answer)

    answer = call(args.addr, args.data_dir, credential, "Query", "clients.list", {})
    passed &= check(
        "owner ops are forbidden to a client",
        error_code(answer) == "forbidden",
        answer,
    )

    answer = call(args.addr, args.data_dir, None, "Query", "clients.whoami", {})
    passed &= check(
        "client ops need a credential",
        error_code(answer) == "client_required",
        answer,
    )

    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
