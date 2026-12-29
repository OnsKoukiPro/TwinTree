"""Build README diagrams using the project's embedded Outfit/JetBrains Mono fonts.

Run from any directory with Python 3. No third-party packages are required.
"""

from html import escape
from pathlib import Path
import re


ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / ".github" / "assets"


def animate_svg(svg):
    """Match the profile README's SMIL typing and staggered reveal effects.

    Static SVG content stays visible in viewers that do not support SMIL.
    """
    counter = 0

    def reveal(match):
        nonlocal counter
        index = counter
        counter += 1
        node = match.group(0)
        x = float(re.search(r'x="([\d.-]+)"', node).group(1))
        y = float(re.search(r'y="([\d.-]+)"', node).group(1))
        size = float(re.search(r'font-size="([\d.]+)"', node).group(1))
        begin = 0.15 + min(index, 10) * 0.09
        ident = f"readme-reveal-{index}"
        if size >= 40:
            steps = ";".join(str(i * 120) for i in range(11))
            return (f'<clipPath id="{ident}"><rect x="{x - 4}" y="{y - size * 1.2}" '
                    f'width="1200" height="{size * 1.6}">'
                    '<set attributeName="width" to="0" begin="0s" fill="freeze"/>'
                    f'<animate attributeName="width" values="{steps}" calcMode="discrete" '
                    f'dur="0.9s" begin="{begin:.2f}s" fill="freeze"/>'
                    f'</rect></clipPath><g clip-path="url(#{ident})">{node}</g>')
        return (f'<filter id="{ident}" x="-10%" y="-50%" width="120%" height="200%">'
                '<feGaussianBlur stdDeviation="0">'
                '<set attributeName="stdDeviation" to="5" begin="0s" fill="freeze"/>'
                f'<animate attributeName="stdDeviation" values="5;0" dur="0.7s" '
                f'begin="{begin:.2f}s" fill="freeze"/></feGaussianBlur></filter>'
                f'<g filter="url(#{ident})">'
                '<set attributeName="opacity" to="0" begin="0s" fill="freeze"/>'
                f'<animate attributeName="opacity" values="0;1" dur="0.7s" begin="{begin:.2f}s" fill="freeze"/>'
                f'<animateTransform attributeName="transform" type="translate" values="0 8;0 0" '
                f'dur="0.7s" begin="{begin:.2f}s" fill="freeze"/>{node}</g>')

    return re.sub(r'<text\b[^>]*>.*?</text>', reveal, svg)


def build(theme):
    source = (ASSETS / f"banner-{theme}.svg").read_text(encoding="utf-8")
    if "readme-reveal-" not in source:
        (ASSETS / f"banner-{theme}.svg").write_text(animate_svg(source), encoding="utf-8")
    fonts = "".join(re.findall(r"@font-face\{[^}]+\}", source))
    dark = theme == "dark"
    bg, fg, muted, line, blue, green = (
        ("#0d1117", "#ededed", "#a5adb8", "#30363d", "#58a6ff", "#7ee787")
        if dark else
        ("#ffffff", "#18212b", "#59636f", "#d0d7de", "#0969da", "#1a7f37")
    )

    def text(x, y, value, size=24, color=None, mono=False):
        return (f'<text x="{x}" y="{y}" class="{"m" if mono else "s"}" '
                f'font-size="{size}" fill="{color or fg}">{escape(value)}</text>')

    def rule(x1, y1, x2, y2, color=None):
        return (f'<path d="M{x1} {y1}H{x2}" stroke="{color or line}"/>' if y1 == y2
                else f'<path d="M{x1} {y1}L{x2} {y2}" stroke="{color or line}"/>')

    def save(name, height, title, body):
        svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="{height}" '
               f'viewBox="0 0 1200 {height}" fill="none" role="img" aria-labelledby="title">'
               f'<title id="title">{escape(title)}</title><style>{fonts}'
               '.s{font-family:Outfit,sans-serif;font-weight:300}'
               '.m{font-family:JetBrainsMono,monospace;font-weight:300}</style>'
               f'<rect width="1200" height="{height}" fill="{bg}"/>{body}</svg>\n')
        (ASSETS / f"{name}-{theme}.svg").write_text(animate_svg(svg), encoding="utf-8")

    sections = [
        ("scope-title", "01 / CAPABILITIES", "Implementation status", "Supported operations, platform coverage, and pending features."),
        ("try-title", "02 / USAGE", "CLI workflow", "Initialize roots, capture observations, validate a plan, and execute."),
        ("how-title", "03 / ARCHITECTURE", "State and operation flow", "Filesystem scanning, durable state, reconciliation, and execution."),
        ("details-title", "04 / REFERENCE", "Implementation reference", "Commands, recovery guarantees, validation, and limitations."),
    ]
    for name, label, heading, caption in sections:
        save(name, 170, f"{label}: {heading} {caption}",
             rule(0, 12, 1200, 12) + text(0, 46, label, 15, blue, True)
             + text(0, 103, heading, 48) + text(0, 143, caption, 23, muted))

    body = ""
    cards = [
        ("WINDOWS + UNIX", "Tracking and planning", ["Persistent observations; conflict detection.", "Dependency graphs; saved-plan validation."], blue),
        ("UNIX ONLY", "Single-file execution", ["Upload / download; nested parent creation.", "Journal recovery; explicit staging cleanup."], green),
        ("NOT IMPLEMENTED", "Pending operations", ["Multiple files, overwrites, and deletions.", "Windows execution; network remote backend."], muted),
    ]
    for i, (label, heading, lines, accent) in enumerate(cards):
        x = i * 406
        body += rule(x, 12, x + 380, 12, accent)
        body += text(x, 49, label, 15, accent, True) + text(x, 99, heading, 34)
        for j, value in enumerate(lines):
            body += text(x, 143 + 32 * j, value, 19, muted)
    save("scope", 210, "Track changes and plan on both platforms. Execute one new file on Unix. Multiple-file execution is next.", body)

    body = text(0, 33, "ONE NEW FILE / UPLOAD EXAMPLE", 15, blue, True)
    for x, label, copied in [(0, "BEFORE EXECUTION", False), (660, "AFTER EXECUTION", True)]:
        body += rule(x, 59, x + 540, 59) + text(x, 95, label, 14, muted, True)
        for dx, folder in [(0, "device/"), (290, "cloud/")]:
            px = x + dx
            body += text(px, 150, folder, 27, fg, True)
            body += rule(px + 9, 168, px + 9, 198)
            body += rule(px + 9, 198, px + 31, 198)
            present = folder == "device/" or copied
            body += text(px + 40, 205, "hello.txt" if present else "(empty)", 20, green if present else muted, True)
    body += text(0, 262, "Download direction: source in cloud/, destination in device/.", 23, muted)
    save("first-sync", 290, "Before: hello.txt exists only in device. After: hello.txt exists in both device and cloud. Reverse the source to download.", body)

    body = text(0, 32, "EXECUTION JOURNAL / DURABLE STATES", 15, blue, True)
    stages = [("intent", "Persist intent", "Journal before staging."),
              ("staged", "Verify staged content", "Copy, hash, and fsync."),
              ("published", "Link destination", "Fail if destination exists."),
              ("done", "Commit baseline", "Record file and parents.")]
    for i, (number, heading, caption) in enumerate(stages):
        x = i * 305
        body += rule(x, 65, x + 275, 65)
        body += text(x, 109, number, 24, blue, True)
        body += text(x, 156, heading, 28) + text(x, 193, caption, 21, muted)
    body += rule(0, 226, 1200, 226)
    body += text(0, 269, "RESUME", 15, green, True)
    body += text(140, 269, "Repeat execution. Identity checks must pass before work continues.", 23)
    body += text(0, 315, "CLEAN UP", 15, blue, True)
    body += text(140, 315, "Remove the staging link explicitly after execution completes.", 23, muted)
    save("recovery", 345, "Record intent, stage and verify, publish without replacing, commit agreement. Repeat execution to resume if identity checks pass. Explicit cleanup follows completion.", body)

    def box(x, y, w, h, label, heading, lines, accent=blue):
        result = f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="4" stroke="{line}"/>'
        result += text(x + 20, y + 33, label, 14, accent, True)
        result += text(x + 20, y + 76, heading, 29)
        for j, value in enumerate(lines):
            result += text(x + 20, y + 114 + 29 * j, value, 21, muted)
        return result

    body = text(0, 30, "COMPONENTS / PERSISTENCE BOUNDARIES", 15, blue, True)
    body += box(0, 60, 330, 190, "FILESYSTEM INPUTS", "Two registered roots", ["Local: device/", "Remote stand-in: cloud/"])
    body += box(435, 60, 330, 190, "SCANNER + STORE", "SQLite state", ["Observations and baseline", "Saved plans and journals"], green)
    body += box(870, 60, 330, 190, "RECONCILER + PLANNER", "Operation graph", ["Three-way state comparison", "Dependency-ordered nodes"])
    body += rule(330, 150, 435, 150, blue) + rule(765, 150, 870, 150, blue)
    body += text(348, 136, "scan", 14, muted, True) + text(784, 136, "read", 14, muted, True)
    body += box(0, 320, 540, 180, "UNIX EXECUTOR", "Validated file publication", ["Stage, verify, hard-link, fsync", "Create missing parents; journal directory identities"])
    body += box(660, 320, 540, 180, "EXPLICIT CLEANUP", "Staging artifact removal", ["Quarantine, verify identity, journal unlink", "Retain the empty private cleanup directory"], green)
    body += text(0, 294, "EXPLICIT COMMANDS / JOURNALED FILESYSTEM MUTATIONS", 15, blue, True)
    body += text(0, 544, "All state is local. The remote root has no network backend.", 23, muted)
    save("architecture", 570, "Two local filesystem roots feed the scanner and SQLite store. Reconciliation reads observations and baseline to build a dependency graph. Unix execution and explicit cleanup use durable journals. There is no network backend.", body)

    # Compact README overview: connected components and actual file dependencies.
    def arrow(x1, y1, x2, y2, color=blue):
        return (f'<path d="M{x1} {y1}L{x2} {y2}" stroke="{color}" stroke-width="2"/>'
                f'<path d="M{x2 - 9} {y2 - 6}L{x2} {y2}L{x2 - 9} {y2 + 6}" stroke="{color}" stroke-width="2"/>')

    def folder(x, y, label, accent):
        return (f'<path d="M{x} {y + 10}V{y}H{x + 28}L{x + 38} {y + 10}H{x + 70}V{y + 48}H{x}Z" '
                f'stroke="{accent}" stroke-width="2"/>'
                + text(x + 92, y + 32, label, 25, fg, True))

    body = text(0, 30, "01 / OBSERVE AND PLAN", 16, blue, True)
    body += folder(20, 77, "device/", blue) + folder(20, 161, "cloud/", green)
    body += text(20, 246, "LOCAL FILESYSTEM ROOTS", 15, muted, True)
    body += '<path d="M288 101H321V185H288M321 143H365" stroke="' + blue + '" stroke-width="2"/>'
    body += arrow(365, 143, 398, 143)
    body += box(400, 65, 320, 170, "SCAN + HASH", "SQLite observations", ["Commit both roots together.", "Failure rolls back both."], blue)
    body += arrow(720, 143, 810, 143)
    body += box(810, 65, 390, 170, "RECONCILE + PLAN", "Dependency graph", ["Local / baseline / remote", "Concurrent edits: conflict"], green)
    body += rule(0, 280, 1200, 280)
    body += text(0, 322, "02 / EXAMPLE OPERATION ORDER", 16, blue, True)
    for x, label, heading in [(0, "PARENT", "Create docs/"), (420, "CHILD", "Create notes/"), (840, "FILE", "Upload todo.txt")]:
        body += box(x, 350, 360, 110, label, heading, [])
    body += arrow(360, 405, 420, 405) + arrow(780, 405, 840, 405)
    body += text(0, 499, "DESTINATION", 15, muted, True)
    body += text(175, 499, "cloud/docs/notes/todo.txt", 24, green, True)
    body += rule(0, 535, 1200, 535)
    body += text(0, 577, "03 / EXECUTE AND RECOVER", 16, blue, True)
    states = [("intent", "Journal"), ("staged", "Copy + hash + fsync"),
              ("published", "Hard-link; no overwrite"), ("done", "Commit baseline")]
    for i, (state, caption) in enumerate(states):
        x = i * 310
        body += f'<rect x="{x}" y="606" width="270" height="108" rx="4" stroke="{line}"/>'
        body += text(x + 18, 647, state, 25, green, True)
        body += text(x + 18, 687, caption, 21, muted)
        if i < 3:
            body += arrow(x + 270, 660, x + 310, 660, green)
    body += text(0, 760, "RESTART", 15, blue, True) + text(145, 760, "Repeat execution; recheck identities before continuing.", 24)
    body += text(0, 804, "CLEANUP", 15, blue, True) + text(145, 804, "Explicit command removes the staging link after completion.", 24)
    save("overview", 835, "TwinTree architecture: two local roots feed atomic SQLite observations, then three-way reconciliation and a dependency graph. Example: create docs, create notes, upload todo.txt. Explicit Unix execution journals intent, staged, published and done. Restart rechecks identities; cleanup explicitly removes staging.", body)

    body = text(0, 31, "COMMANDS / INPUTS AND PERSISTED OUTPUTS", 15, blue, True)
    rows = [
        ("01", "init", "Existing root paths", "Registered paths + root identities"),
        ("02", "scan", "Live filesystem entries", "Atomic local + remote observations"),
        ("03", "save-plan", "Observations + baseline", "Saved graph + input snapshots"),
        ("04", "validate-plan ID", "Saved inputs + live state", "Validation result; no baseline update"),
        ("05", "execute-new-file ID", "Eligible saved plan", "Execution journal + verified baseline"),
        ("06", "cleanup-execution ID", "Completed execution", "Cleanup journal; staging link removed"),
    ]
    for i, (number, command, inputs, outputs) in enumerate(rows):
        y = 67 + i * 83
        body += rule(0, y, 1200, y)
        body += text(0, y + 35, number, 18, blue, True)
        body += text(65, y + 35, command, 20, fg, True)
        body += text(420, y + 35, inputs, 22, muted)
        body += text(760, y + 35, outputs, 21)
    save("cli-flow", 570, "init registers roots; scan records observations; save-plan persists the graph; validate-plan checks live state; execute-new-file publishes one eligible file; cleanup-execution removes the owned staging link.", body)

    body = text(0, 31, "DEPENDENCY GRAPH / NESTED UPLOAD", 15, blue, True)
    nodes = [
        (0, "NODE 1", "Create docs/", "Destination parent directory"),
        (420, "NODE 2", "Create notes/", "Destination: docs/notes/"),
        (840, "NODE 3", "Upload todo.txt", "Destination: docs/notes/todo.txt"),
    ]
    for x, label, heading, caption in nodes:
        body += box(x, 65, 360, 165, label, heading, [caption])
    for x in (360, 780):
        body += rule(x, 145, x + 60, 145, blue)
        body += f'<path d="M{x + 49} 139L{x + 60} 145L{x + 49} 151" stroke="{blue}"/>'
    body += text(0, 277, "DEPENDENCY ORDER", 15, green, True)
    body += text(0, 315, "Create missing parents before publishing the file. Existing parents are validated.", 25)
    body += text(0, 360, "Current executor scope: one new file and its ancestor directory operations on Unix.", 23, muted)
    save("dependencies", 390, "Example dependency graph: create docs, create docs/notes, then upload docs/notes/todo.txt. Existing parents are validated. Only one new file and its ancestor operations can execute on Unix.", body)

    body = text(0, 31, "CLEANUP JOURNAL / ARTIFACT LIFECYCLE", 15, blue, True)
    cleanup = [
        ("intent", "Record cleanup intent", "Create private directory."),
        ("ready", "Verify quarantine", "Move staging link; fsync."),
        ("deleting", "Journal before unlink", "Unlink staging; fsync."),
        ("done", "Record completion", "Retain empty directory."),
    ]
    for i, (state, heading, caption) in enumerate(cleanup):
        x = i * 305
        body += rule(x, 65, x + 275, 65, green)
        body += text(x, 107, state, 24, green, True)
        body += text(x, 155, heading, 26)
        body += text(x, 193, caption, 21, muted)
    body += rule(0, 230, 1200, 230)
    body += text(0, 274, "PRESERVED", 15, blue, True)
    body += text(180, 274, "Published file and baseline remain unchanged by cleanup.", 24)
    body += text(0, 319, "STOP CONDITION", 15, blue, True)
    body += text(180, 319, "Unclaimed directories or replaced artifacts require inspection.", 24, muted)
    save("cleanup-flow", 350, "Cleanup states: intent, ready, deleting, done. Quarantine the staging link, verify its identity, journal deletion, unlink and flush. Retain the empty private directory. Cleanup does not change the published file or baseline. Unclaimed or replaced artifacts stop recovery.", body)

    body = text(0, 31, "RESOURCE MODEL / SCANNING AND PLANNING", 15, blue, True)
    body += box(0, 65, 575, 235, "STREAMED INGESTION", "Filesystem scan", [
        "Directory handles scale with tree depth.",
        "64 KiB content-hashing buffer.",
        "SQLite cache target: 8 MiB.",
        "Temporary SQLite storage uses disk.",
    ], green)
    body += box(625, 65, 575, 235, "COLLECTED STATE", "Planning and validation", [
        "Memory scales with entry count.",
        "Saved-plan validation collects inputs.",
        "Collecting library APIs retain entries.",
        "No fixed total process memory limit.",
    ])
    body += text(0, 349, "STRESS FIXTURES", 15, blue, True)
    body += text(0, 393, "10,000 and 100,000 entries checked. Million-file validation remains pending.", 25)
    save("resources", 425, "Scans stream into SQLite with directory handles proportional to depth, a 64 KiB hash buffer, an 8 MiB cache target, and disk-backed temporary storage. Planning, validation, and collecting APIs use memory proportional to entry count. No fixed process memory limit. Stress fixtures checked at 10,000 and 100,000 entries; one million remains pending.", body)

    body = text(0, 31, "SAFETY CHECKS / FAILURE BEHAVIOR", 15, blue, True)
    checks = [
        ("ROOT IDENTITIES", "Detect root replacement", ["Compare registered filesystem identities.", "Reject mismatches across restarts."]),
        ("HANDLE-RELATIVE I/O", "Validate traversal", ["Retain opened directory handles.", "Reject encountered links and special files."]),
        ("HASH + METADATA", "Detect observed mutation", ["BLAKE3 content hashes; before/after checks.", "Reject visible identity or metadata changes."]),
        ("DATABASE LOCK", "Serialize database writers", ["Hold a process lock for the database.", "Prevent competing TwinTree updates."]),
        ("SCAN TRANSACTION", "Commit both observations", ["Publish local and remote scans together.", "Rollback both if traversal fails."]),
        ("EXECUTION JOURNAL", "Validate restart recovery", ["Recheck owned artifact identities.", "Preserve unclaimed or replaced artifacts."]),
    ]
    for i, (label, heading, lines) in enumerate(checks):
        body += box((i % 2) * 615, 60 + (i // 2) * 190, 585, 170, label, heading, lines)
    body += text(0, 653, "Limit: concurrent external changes can occur between checks; scans are not atomic snapshots.", 23, muted)
    save("checks", 680, "Root identity checks detect replacements. Handle-relative traversal rejects links and special files. Hash and metadata checks detect observed mutations. A database lock serializes writers. Scan transactions publish both observations or neither. Recovery preserves unclaimed artifacts. Concurrent external changes remain possible between checks.", body)


if __name__ == "__main__":
    for theme in ("dark", "light"):
        build(theme)
