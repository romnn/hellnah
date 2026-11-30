"""Draws the decision diagram for Claude Code as SVG files for the README.

The site draws the same diagram in HTML from `data/harnesses.yaml`; a README cannot carry
that HTML, so this writes it as four images in `screenshots/`: wide and narrow, each in a
light and a dark version, which the README picks between with `<picture>`.

Run it from `docs/` as `task docs:diagram` does. It reads the theme's fonts from the Hugo
module, embeds the characters the diagram uses, and measures every word with them, so the
text wraps where the browser would wrap it.
"""

import base64
import json
import re
import subprocess
from dataclasses import dataclass
from html import escape
from io import BytesIO
from pathlib import Path

import yaml
from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

HARNESS = "claude-code"
QUESTIONS_ORDER = ("always_deny", "ask_user", "allow")


@dataclass(frozen=True)
class Scheme:
    """The colors of one theme, as the site's stylesheet gives them."""

    name: str
    text: str
    muted: str
    line: str
    pill: str
    # The background of inline code, as the site's theme sets it.
    chip: str
    # Questions take the theme's blue.
    question: str
    verdicts: dict[str, str]


LIGHT = Scheme(
    name="light",
    text="#1f2328",
    muted="#59636e",
    line="#b8bec7",
    pill="#f3f4f6",
    chip="#f3f5f8",
    question="#0055bb",
    verdicts={
        "always_deny": "#c93c3c",
        "ask_user": "#b86e0f",
        "allow": "#2e8f2e",
        "let_harness_decide": "#5c6370",
    },
)
DARK = Scheme(
    name="dark",
    text="#e6edf3",
    muted="#9198a1",
    line="#4a515b",
    pill="#1c2129",
    chip="#22262d",
    question="#8ab4f8",
    verdicts={
        "always_deny": "#f08585",
        "ask_user": "#f5b462",
        "allow": "#7fd07f",
        "let_harness_decide": "#b8bec8",
    },
)


@dataclass(frozen=True)
class Face:
    """A font at one weight: its CSS family name, its file, and its glyph widths."""

    family: str
    weight: int
    font: TTFont

    def width(self, text: str, size: float) -> float:
        cmap = self.font.getBestCmap()
        metrics = self.font["hmtx"].metrics
        units = sum(metrics[cmap.get(ord(char), ".notdef")][0] for char in text)
        return units * size / self.font["head"].unitsPerEm


@dataclass(frozen=True)
class Run:
    """A word or code span, and whether it joins the one before without a space."""

    text: str
    code: bool
    glued: bool = False


TEXT_SIZE = 15.0
CODE_SIZE = 13.5
LABEL_SIZE = 13.5
LINE_HEIGHT = 22.0


class Fonts:
    """The diagram's faces, and the CSS that embeds each as a subset."""

    def __init__(self, fonts_dir: Path) -> None:
        figtree = TTFont(fonts_dir / "figtree.woff2")
        geist = TTFont(fonts_dir / "geist-mono.woff2")
        self.regular = Face("D Figtree", 400, instancer.instantiateVariableFont(figtree, {"wght": 400}))
        figtree = TTFont(fonts_dir / "figtree.woff2")
        self.bold = Face("D Figtree", 600, instancer.instantiateVariableFont(figtree, {"wght": 600}))
        self.label = Face("D Geist Mono", 600, instancer.instantiateVariableFont(geist, {"wght": 600}))
        geist = TTFont(fonts_dir / "geist-mono.woff2")
        self.mono = Face("D Geist Mono", 400, instancer.instantiateVariableFont(geist, {"wght": 400}))

    def css(self, text: str) -> str:
        """Returns `@font-face` rules that embed every face, cut to the characters in text."""
        rules = []
        for face in (self.regular, self.bold, self.label, self.mono):
            font = TTFont(BytesIO(_save(face.font)))
            options = subset.Options()
            options.flavor = "woff2"
            options.layout_features = []
            subsetter = subset.Subsetter(options)
            subsetter.populate(text=text)
            subsetter.subset(font)
            data = base64.b64encode(_save(font, "woff2")).decode()
            rules.append(
                f"@font-face{{font-family:'{face.family}';font-weight:{face.weight};"
                f"src:url(data:font/woff2;base64,{data}) format('woff2')}}"
            )
        return "".join(rules)


def _save(font: TTFont, flavor: str | None = None) -> bytes:
    buffer = BytesIO()
    # The modification time fontTools would stamp makes every run's output differ.
    font.recalcTimestamp = False
    font.flavor = flavor
    font.save(buffer)
    return buffer.getvalue()


def runs(markdown: str) -> list[Run]:
    """Splits text with backticks into words and code spans, noting which touch the one before."""
    words: list[Run] = []
    ended_with_space = True
    for index, part in enumerate(re.split(r"`([^`]*)`", markdown)):
        if not part:
            continue
        if index % 2 == 1:
            words.append(Run(part, True, glued=not ended_with_space))
            ended_with_space = False
            continue
        for position, word in enumerate(part.split(" ")):
            if word:
                glued = position == 0 and not ended_with_space
                words.append(Run(word, False, glued=glued))
        ended_with_space = part.endswith(" ")
    return words


def wrap(fonts: Fonts, text: list[Run], width: float, bold: bool = False) -> list[list[Run]]:
    """Breaks runs into lines no wider than width, at spaces, keeping code runs whole."""
    face = fonts.bold if bold else fonts.regular
    words = text

    def measure(word: Run) -> float:
        if word.code:
            return fonts.mono.width(word.text, CODE_SIZE)
        return face.width(word.text, TEXT_SIZE)

    space = face.width(" ", TEXT_SIZE)
    lines: list[list[Run]] = [[]]
    used = 0.0
    for word in words:
        needed = measure(word) + (space if lines[-1] and not word.glued else 0)
        if lines[-1] and used + needed > width:
            lines.append([])
            used = 0.0
            needed = measure(word)
        lines[-1].append(word)
        used += needed
    return lines


@dataclass(frozen=True)
class Line:
    """One set line: its words, its baseline below the first line's, and its indent."""

    runs: list[Run]
    dy: float
    indent: float
    bullet: bool


PARAGRAPH_GAP = 5.0
BULLET_INDENT = 14.0


def layout(fonts: Fonts, text: str, width: float, bold: bool = False) -> list[Line]:
    """Sets Markdown paragraphs and `- ` lists, wrapping each item under its own first word."""
    lines: list[Line] = []
    dy = 0.0
    for index, paragraph in enumerate(text.strip().split("\n\n")):
        if index:
            dy += PARAGRAPH_GAP
        rows = paragraph.splitlines()
        if all(row.startswith("- ") for row in rows):
            items = [(row[2:], True) for row in rows]
        else:
            items = [(" ".join(rows), False)]
        for item, bullet in items:
            indent = BULLET_INDENT if bullet else 0.0
            for position, words in enumerate(wrap(fonts, runs(item), width - indent, bold)):
                lines.append(Line(words, dy, indent, bullet and position == 0))
                dy += LINE_HEIGHT
    return lines


def height(lines: list[Line]) -> float:
    return lines[-1].dy + LINE_HEIGHT


@dataclass
class Canvas:
    """Collects SVG elements and the text they set."""

    fonts: Fonts
    scheme: Scheme
    parts: list[str]
    chars: set[str]

    def text_lines(
        self,
        lines: list[Line],
        x: float,
        y: float,
        fill: str,
        bold: bool = False,
        center: float | None = None,
    ) -> None:
        face = self.fonts.bold if bold else self.fonts.regular
        for line in lines:
            baseline = y + line.dy
            if line.bullet:
                self.parts.append(
                    f'<circle cx="{x + 4:.1f}" cy="{baseline - 5:.1f}" r="2.25" '
                    f'fill="{self.scheme.muted}"/>'
                )
            # Every word is placed where the browser would set it, so a code span's background
            # sits right behind it, on centered lines too.
            space = face.width(" ", TEXT_SIZE)
            widths = [
                self.fonts.mono.width(word.text, CODE_SIZE)
                if word.code
                else face.width(word.text, TEXT_SIZE)
                for word in line.runs
            ]
            gaps = [space if index and not word.glued else 0.0 for index, word in enumerate(line.runs)]
            left = x + line.indent
            if center is not None:
                left = center - (sum(widths) + sum(gaps)) / 2
            spans = []
            cursor = left
            for word, width, gap in zip(line.runs, widths, gaps, strict=True):
                cursor += gap
                self.chars.update(word.text)
                if word.code:
                    pad = 0.2 * CODE_SIZE
                    self.parts.append(
                        f'<rect x="{cursor - pad:.1f}" y="{baseline - 13:.1f}" '
                        f'width="{width + 2 * pad:.1f}" height="18" rx="3.5" '
                        f'fill="{self.scheme.chip}"/>'
                    )
                    spans.append(
                        f'<tspan x="{cursor:.1f}" font-family="D Geist Mono" '
                        f'font-size="{CODE_SIZE}">{escape(word.text)}</tspan>'
                    )
                else:
                    spans.append(f'<tspan x="{cursor:.1f}">{escape(word.text)}</tspan>')
                cursor += width
            self.parts.append(
                f'<text y="{baseline:.1f}" font-family="D Figtree" '
                f'font-weight="{face.weight}" font-size="{TEXT_SIZE}" fill="{fill}">'
                + "".join(spans)
                + "</text>"
            )

    def label(self, text: str, x: float, y: float, fill: str, size: float = LABEL_SIZE, mono: bool = False) -> None:
        self.chars.update(text)
        family = "D Geist Mono" if mono else "D Figtree"
        weight = 600 if mono else 400
        self.parts.append(
            f'<text x="{x:.1f}" y="{y:.1f}" font-family="{family}" font-weight="{weight}" '
            f'font-size="{size}" fill="{fill}">{escape(text)}</text>'
        )

    def box(
        self,
        x: float,
        y: float,
        w: float,
        h: float,
        radius: float = 6,
        fill: str = "none",
        stroke: str | None = None,
    ) -> None:
        self.parts.append(
            f'<rect x="{x + 0.5:.1f}" y="{y + 0.5:.1f}" width="{w - 1:.1f}" height="{h - 1:.1f}" '
            f'rx="{radius}" fill="{fill}" stroke="{stroke or self.scheme.line}"/>'
        )

    def arrow_down(self, x: float, y1: float, y2: float) -> None:
        self.parts.append(
            f'<path d="M{x:.1f} {y1:.1f}V{y2 - 6:.1f}" stroke="{self.scheme.muted}" stroke-width="1.5"/>'
            f'<path d="M{x - 4.5:.1f} {y2 - 7:.1f}L{x:.1f} {y2:.1f}L{x + 4.5:.1f} {y2 - 7:.1f}Z" fill="{self.scheme.muted}"/>'
        )

    def arrow_right(self, x1: float, x2: float, y: float) -> None:
        self.parts.append(
            f'<path d="M{x1:.1f} {y:.1f}H{x2 - 6:.1f}" stroke="{self.scheme.muted}" stroke-width="1.5"/>'
            f'<path d="M{x2 - 7:.1f} {y - 4.5:.1f}L{x2:.1f} {y:.1f}L{x2 - 7:.1f} {y + 4.5:.1f}Z" fill="{self.scheme.muted}"/>'
        )

    def line(self, x: float, y1: float, y2: float) -> None:
        self.parts.append(f'<path d="M{x:.1f} {y1:.1f}V{y2:.1f}" stroke="{self.scheme.muted}" stroke-width="1.5"/>')

    def svg(self, width: float, height: float, title: str) -> str:
        css = self.fonts.css("".join(sorted(self.chars)) + " ")
        return (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{width:.0f}" height="{height:.0f}" '
            f'viewBox="0 0 {width:.0f} {height:.0f}" role="img" aria-label="{escape(title)}">'
            f"<style>{css}</style>" + "".join(self.parts) + "</svg>\n"
        )


@dataclass(frozen=True)
class Step:
    question: str
    decision: str
    outcome: str


PAD_X = 16.0
PAD_Y = 12.0
LABEL_GAP = 21.0
ARROW = 30.0
TITLE = "How hellnah decides a call in Claude Code"


@dataclass
class Box:
    """A box placed on the canvas, with the lines it sets."""

    x: float
    y: float
    w: float
    h: float
    lines: list[Line]

    @property
    def bottom(self) -> float:
        return self.y + self.h

    @property
    def middle(self) -> float:
        return self.y + self.h / 2


def text_box(fonts: Fonts, text: str, x: float, w: float, bold: bool = False) -> Box:
    lines = layout(fonts, text, w - 2 * PAD_X, bold=bold)
    return Box(x, 0.0, w, 2 * PAD_Y + height(lines) - 6, lines)


def outcome_box(fonts: Fonts, text: str, x: float, w: float) -> Box:
    lines = layout(fonts, text, w - 2 * PAD_X)
    return Box(x, 0.0, w, PAD_Y + LABEL_GAP + height(lines) + PAD_Y - 6, lines)


def draw_text_box(
    canvas: Canvas, box: Box, bold: bool = False, pill: bool = False, center: bool = False
) -> None:
    if pill:
        canvas.box(box.x, box.y, box.w, box.h, radius=14, fill=canvas.scheme.pill)
        canvas.text_lines(
            box.lines, box.x, box.y + PAD_Y + 15, canvas.scheme.text, center=box.x + box.w / 2
        )
        return
    canvas.box(box.x, box.y, box.w, box.h)
    # A bold box is a question.
    color = canvas.scheme.question if bold else canvas.scheme.text
    middle = box.x + box.w / 2 if center else None
    canvas.text_lines(
        box.lines, box.x + PAD_X, box.y + PAD_Y + 15, color, bold=bold, center=middle
    )


def draw_outcome(canvas: Canvas, box: Box, decision: str) -> None:
    color = canvas.scheme.verdicts[decision]
    canvas.box(box.x, box.y, box.w, box.h, stroke=color)
    canvas.label(decision, box.x + PAD_X, box.y + PAD_Y + 13, color, mono=True)
    canvas.text_lines(box.lines, box.x + PAD_X, box.y + PAD_Y + LABEL_GAP + 15, canvas.scheme.text)


def wide(fonts: Fonts, scheme: Scheme, entry: tuple[str, str], steps: list[Step]) -> str:
    """Lays the questions down the left and each decision to the right of its question."""
    canvas = Canvas(fonts, scheme, [], set())
    left_w, gap, right_w = 320.0, 60.0, 440.0
    right_x = left_w + gap
    spine = left_w / 2
    start = text_box(fonts, entry[0], 0, left_w)
    read = text_box(fonts, entry[1], 0, left_w)
    read.y = start.bottom + ARROW
    y = read.bottom + ARROW
    rows: list[tuple[Box, Box]] = []
    for index, step in enumerate(steps):
        question = text_box(fonts, step.question, 0, left_w, bold=index < len(steps) - 1)
        outcome = outcome_box(fonts, step.outcome, right_x, right_w)
        height = max(question.h, outcome.h)
        question.y = y + (height - question.h) / 2
        outcome.y = y + (height - outcome.h) / 2
        rows.append((question, outcome))
        y += height + ARROW + 8

    draw_text_box(canvas, start, pill=True)
    canvas.arrow_down(spine, start.bottom, read.y)
    draw_text_box(canvas, read)
    canvas.arrow_down(spine, read.bottom, rows[0][0].y)
    for index, (step, (question, outcome)) in enumerate(zip(steps, rows, strict=True)):
        last = index == len(steps) - 1
        draw_text_box(canvas, question, bold=not last, center=True)
        draw_outcome(canvas, outcome, step.decision)
        canvas.arrow_right(left_w, right_x, question.middle)
        if not last:
            canvas.label("yes", left_w + gap / 2 - 10, question.middle - 8, scheme.muted)
            following = rows[index + 1][0]
            canvas.arrow_down(spine, question.bottom, following.y)
            canvas.label("no", spine + 9, (question.bottom + following.y) / 2 + 5, scheme.muted)
    height = max(rows[-1][0].bottom, rows[-1][1].bottom)
    return canvas.svg(left_w + gap + right_w, height + 1, TITLE)


def narrow(fonts: Fonts, scheme: Scheme, entry: tuple[str, str], steps: list[Step]) -> str:
    """Stacks the questions on a spine, each decision on a branch off it to the right."""
    canvas = Canvas(fonts, scheme, [], set())
    width, spine, indent = 330.0, 22.0, 46.0
    start = text_box(fonts, entry[0], 0, width)
    read = text_box(fonts, entry[1], 0, width)
    read.y = start.bottom + ARROW
    y = read.bottom + ARROW
    rows: list[tuple[Box, Box]] = []
    for index, step in enumerate(steps):
        question = text_box(fonts, step.question, 0, width, bold=index < len(steps) - 1)
        question.y = y
        outcome = outcome_box(fonts, step.outcome, indent, width - indent)
        outcome.y = question.bottom + 22
        rows.append((question, outcome))
        y = outcome.bottom + ARROW

    draw_text_box(canvas, start, pill=True)
    canvas.arrow_down(spine, start.bottom, read.y)
    draw_text_box(canvas, read)
    canvas.arrow_down(spine, read.bottom, rows[0][0].y)
    for index, (step, (question, outcome)) in enumerate(zip(steps, rows, strict=True)):
        last = index == len(steps) - 1
        draw_text_box(canvas, question, bold=not last, center=True)
        draw_outcome(canvas, outcome, step.decision)
        # The branch to the decision leaves the spine and turns right into the box.
        branch = outcome.y + PAD_Y + 9
        canvas.line(spine, question.bottom, branch)
        canvas.arrow_right(spine, indent, branch)
        if not last:
            canvas.label("yes", spine + 6, question.bottom + 16, scheme.muted)
            following = rows[index + 1][0]
            canvas.arrow_down(spine, branch, following.y)
            canvas.label("no", spine + 7, following.y - 9, scheme.muted)
    return canvas.svg(width, rows[-1][1].bottom + 1, TITLE)


def theme_fonts() -> Path:
    """Finds the fonts of the recto theme in Hugo's module cache."""
    mounts = subprocess.run(
        ["hugo", "config", "mounts"], capture_output=True, text=True, check=True
    ).stdout
    # The command prints one JSON object per module, one after another.
    decoder, position = json.JSONDecoder(), 0
    while position < len(mounts):
        module, end = decoder.raw_decode(mounts, position)
        if module["path"] == "github.com/romnn/hugo-recto":
            return Path(module["dir"]) / "static" / "recto" / "fonts"
        position = end + len(mounts[end:]) - len(mounts[end:].lstrip())
    raise SystemExit("hugo config mounts names no hugo-recto module")


def main() -> None:
    data = yaml.safe_load(Path("data/harnesses.yaml").read_text())
    harness = next(h for h in data["harnesses"] if h["id"] == HARNESS)
    steps = [Step(q["question"], q["decision"], harness["outcomes"][q["decision"]]) for q in data["questions"]]
    steps.append(Step("Otherwise", "let_harness_decide", harness["outcomes"]["let_harness_decide"]))
    # The two boxes every call passes through before the questions.
    entry = (data["start"], data["read"])
    fonts = Fonts(theme_fonts())
    out = Path("screenshots")
    out.mkdir(exist_ok=True)
    for scheme in (LIGHT, DARK):
        suffix = "-light" if scheme is LIGHT else ""
        (out / f"decisions{suffix}.svg").write_text(wide(fonts, scheme, entry, steps))
        (out / f"decisions-narrow{suffix}.svg").write_text(narrow(fonts, scheme, entry, steps))


if __name__ == "__main__":
    main()
