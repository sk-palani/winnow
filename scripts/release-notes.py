#!/usr/bin/env python3
"""Write the GitHub release notes for one version, as Markdown on stdout.

The text comes from that version's <release> entry in the metainfo file, so the
notes are written once and the same words appear in the app store listing.

    scripts/release-notes.py 0.2.0 --repo owner/name --prev v0.1.1 --sha256 SHA256SUMS

Exits with an error if the metainfo has no entry for the version, which stops a
release that has no notes.
"""
import argparse
import sys
import xml.etree.ElementTree as ET

METAINFO = "data/io.github.sk_palani.Winnow.metainfo.xml.in"


def release_text(version, metainfo=METAINFO):
    root = ET.parse(metainfo).getroot()
    for release in root.iter("release"):
        if release.get("version") != version:
            continue
        lines = []
        desc = release.find("description")
        for el in desc if desc is not None else []:
            if el.tag == "p":
                lines += [" ".join("".join(el.itertext()).split()), ""]
            elif el.tag in ("ul", "ol"):
                for n, li in enumerate(el.findall("li"), 1):
                    mark = "-" if el.tag == "ul" else f"{n}."
                    lines.append(f"{mark} " + " ".join("".join(li.itertext()).split()))
                lines.append("")
        return "\n".join(lines).strip() or None
    return None


def checksum(path, filename):
    """The SHA-256 of `filename` from a `sha256sum` file, or None."""
    try:
        for line in open(path, encoding="utf-8"):
            digest, _, name = line.strip().partition("  ")
            if name.lstrip("*") == filename:
                return digest
    except OSError:
        pass
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("version")
    ap.add_argument("--repo", help="owner/name, for the comparison link")
    ap.add_argument("--prev", help="the previous tag, for the comparison link")
    ap.add_argument("--sha256", help="a sha256sum file that lists the bundle")
    ap.add_argument("--metainfo", default=METAINFO)
    a = ap.parse_args()

    text = release_text(a.version, a.metainfo)
    if text is None:
        sys.exit(f"error: {a.metainfo} has no release entry with notes for {a.version}")
    bundle = f"Winnow-{a.version}.flatpak"
    out = [text, "", "## Install", "",
           "Download the bundle below, then:", "",
           "```sh", f"flatpak install --user {bundle}", "```", "",
           "The runtime comes from Flathub, so it must be set up as a remote. "
           "If this is an update, the first start rewrites an older catalog once and "
           "keeps a copy of it next to the new one."]
    digest = checksum(a.sha256, bundle) if a.sha256 else None
    if digest:
        out += ["", "## Checksum", "", "SHA-256 of the bundle:", "",
                "```", f"{digest}  {bundle}", "```"]
    if a.repo and a.prev:
        out += ["", f"Full list of changes: https://github.com/{a.repo}/compare/{a.prev}...v{a.version}"]
    print("\n".join(out))


if __name__ == "__main__":
    main()
