"""Shared CRLF-preserving text file patching helper for release scripts."""

from pathlib import Path


def replace_exact(
    text: str,
    old: str,
    new: str,
    *,
    path: Path,
    expected: int | None = None,
    description: str | None = None,
) -> str:
    count = text.count(old)
    label = description or repr(old)
    if expected is not None:
        if count != expected:
            raise SystemExit(
                f"Expected exactly {expected} occurrence(s) of {label} in {path}, found {count}"
            )
    elif count < 1:
        raise SystemExit(f"Expected at least 1 occurrence of {label} in {path}, found 0")
    return text.replace(old, new)


def patch_text_file(
    path: Path,
    replacements: list[tuple[str, str, int | None] | tuple[str, str, int | None, str | None]],
) -> None:
    raw = path.read_bytes()
    eol = "\r\n" if b"\r\n" in raw else "\n"
    text = raw.decode("utf-8").replace("\r\n", "\n")

    for entry in replacements:
        if len(entry) == 4:
            old, new, expected, description = entry
        else:
            old, new, expected = entry
            description = None
        text = replace_exact(text, old, new, path=path, expected=expected, description=description)

    if eol == "\r\n":
        text = text.replace("\n", "\r\n")
    path.write_bytes(text.encode("utf-8"))
