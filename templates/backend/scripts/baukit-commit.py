#!/usr/bin/env python3
"""Print the Git commit that published the Baukit crates of this product.

A Git tag can move. A published crate cannot change, backend/Cargo.lock pins its checksum, and
cargo writes the commit it was packaged from into the crate.
"""

from __future__ import annotations

import argparse
import hashlib
import http
import http.client
import io
import json
import os
import re
import tarfile
import tomllib
from pathlib import Path

CRATE = "baukit-core"
LOCK = Path(__file__).resolve().parents[1] / "backend/Cargo.lock"
DOWNLOAD_HOST = "static.crates.io"
DOWNLOAD_TIMEOUT_SECONDS = 60
COMMIT = re.compile(r"[0-9a-f]{40}")
REVIEWED = "or set BAUKIT_ROOT to a Baukit checkout you reviewed"


def locked_crate(version: str) -> dict[str, str]:
    try:
        packages = tomllib.loads(LOCK.read_text(encoding="utf-8")).get("package", [])
    except OSError as error:
        raise SystemExit(f"cannot read {LOCK}: {error.strerror}") from error
    crates = [package for package in packages if package["name"] == CRATE]
    for crate in crates:
        if crate["version"] == version:
            return crate
    found = ", ".join(crate["version"] for crate in crates) or "none"
    raise SystemExit(
        f"{LOCK} must lock {CRATE} {version}, the version of scripts/check-release.sh, but has "
        f"{found}. Bump the Baukit crates and copy the template scripts of the same version, "
        f"{REVIEWED}."
    )


def crate_archive(version: str) -> bytes:
    cargo_home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    for cached in cargo_home.glob(f"registry/cache/*/{CRATE}-{version}.crate"):
        return cached.read_bytes()
    path = f"/crates/{CRATE}/{CRATE}-{version}.crate"
    connection = http.client.HTTPSConnection(DOWNLOAD_HOST, timeout=DOWNLOAD_TIMEOUT_SECONDS)
    try:
        connection.request("GET", path, headers={"User-Agent": "baukit-release-check"})
        response = connection.getresponse()
        if response.status != http.HTTPStatus.OK:
            raise SystemExit(f"https://{DOWNLOAD_HOST}{path} answered {response.status}")
        return response.read()
    except (OSError, http.client.HTTPException) as error:
        raise SystemExit(f"cannot download https://{DOWNLOAD_HOST}{path}: {error}") from error
    finally:
        connection.close()


def packaged_commit(archive: bytes, version: str) -> str:
    member = f"{CRATE}-{version}/.cargo_vcs_info.json"
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as crate:
        try:
            info = crate.extractfile(member)
        except KeyError:
            info = None
        if info is None:
            raise SystemExit(f"{CRATE} {version} names no commit. Use a release of Baukit.")
        return json.load(info)["git"]["sha1"]


def published_commit(version: str) -> str:
    crate = locked_crate(version)
    source = crate.get("source", "")
    if source.startswith("git+"):
        return source.rpartition("#")[2]
    if "checksum" not in crate:
        raise SystemExit(
            f"{LOCK} has no checksum for {CRATE}, so nothing says which commit Baukit "
            f"{version} is. Use the published Baukit crates, as `baukit new` writes them, "
            f"{REVIEWED}."
        )
    archive = crate_archive(version)
    checksum = hashlib.sha256(archive).hexdigest()
    if checksum != crate["checksum"]:
        raise SystemExit(
            f"{CRATE} {version} has the checksum {checksum}, but {LOCK} pins {crate['checksum']}"
        )
    return packaged_commit(archive, version)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    version = parser.parse_args().version
    commit = published_commit(version)
    if not COMMIT.fullmatch(commit):
        raise SystemExit(f"{CRATE} {version} names {commit!r}, which is no Git commit")
    print(commit)


if __name__ == "__main__":
    main()
