#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = [
#   "pillow>=10.0",
# ]
# ///
"""Deterministic synthetic Eval corpus generator for organize-everything (ADR 0010).

Generates ~24 compact (< 5 MB total), non-private synthetic Items under `evals/corpus/`
covering Documents/PDFs, rendered UI screenshots (including macOS U+202F filenames),
visually distinct artwork/photos, multi-scene ffmpeg screen recordings, and an
audio-only `.mp4` clip.

Usage:
  uv run evals/build_corpus.py
  uv run evals/build_corpus.py --out evals/corpus
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
from typing import Sequence

from PIL import Image, ImageDraw, ImageFont

NARROW_NO_BREAK_SPACE = "\u202f"
CANVAS_W = 960
CANVAS_H = 600


# ---------------------------------------------------------------------------
# Font helpers
# ---------------------------------------------------------------------------

def load_font(size: int, *, mono: bool = False, bold: bool = False) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    candidates: list[tuple[str, int]] = []
    if mono:
        candidates = [
            ("/System/Library/Fonts/Menlo.ttc", 1 if bold else 0),
            ("/System/Library/Fonts/Courier.ttc", 0),
            ("/Library/Fonts/Courier New.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0),
        ]
    else:
        if bold:
            candidates = [
                ("/System/Library/Fonts/Helvetica.ttc", 1),
                ("/System/Library/Fonts/Supplemental/Arial Bold.ttf", 0),
                ("/System/Library/Fonts/Supplemental/Arial.ttf", 0),
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
            ]
        else:
            candidates = [
                ("/System/Library/Fonts/Helvetica.ttc", 0),
                ("/System/Library/Fonts/Supplemental/Arial.ttf", 0),
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
            ]

    for font_path, index in candidates:
        if Path(font_path).is_file():
            try:
                return ImageFont.truetype(font_path, size=size, index=index)
            except OSError:
                continue
    try:
        return ImageFont.load_default(size=size)
    except TypeError:
        return ImageFont.load_default()


# ---------------------------------------------------------------------------
# Minimal standards-compliant deterministic PDF writer (extractable via pdftotext)
# ---------------------------------------------------------------------------

def _pdf_escape(text: str) -> str:
    return (
        text.replace("\\", "\\\\")
        .replace("(", "\\(")
        .replace(")", "\\)")
    )


def write_simple_pdf(path: Path, title: str, lines: Sequence[str]) -> None:
    """Writes a deterministic single-page PDF with Helvetica text streams."""
    stream_cmds = [
        "BT",
        "/F2 18 Tf",
        "54 740 Td",
        f"({_pdf_escape(title)}) Tj",
        "/F1 11 Tf",
        "0 -26 Td",
        "16 TL",
    ]
    for line in lines:
        stream_cmds.append(f"({_pdf_escape(line)}) Tj T*")
    stream_cmds.append("ET")
    content_bytes = ("\n".join(stream_cmds) + "\n").encode("latin-1", errors="replace")

    objects: list[bytes] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
            b"/Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>"
        ),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
        (
            f"<< /Length {len(content_bytes)} >>\nstream\n".encode("ascii")
            + content_bytes
            + b"endstream"
        ),
    ]

    buf = bytearray()
    buf.extend(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets = [0]
    for idx, obj in enumerate(objects, start=1):
        offsets.append(len(buf))
        buf.extend(f"{idx} 0 obj\n".encode("ascii"))
        buf.extend(obj)
        buf.extend(b"\nendobj\n")

    xref_offset = len(buf)
    buf.extend(f"xref\n0 {len(objects) + 1}\n".encode("ascii"))
    buf.extend(b"0000000000 65535 f \n")
    for off in offsets[1:]:
        buf.extend(f"{off:010d} 00000 n \n".encode("ascii"))

    buf.extend(
        (
            f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\n"
            f"startxref\n{xref_offset}\n%%EOF\n"
        ).encode("ascii")
    )

    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(bytes(buf))


# ---------------------------------------------------------------------------
# UI / Scene rendering helpers
# ---------------------------------------------------------------------------

def draw_window_chrome(
    draw: ImageDraw.ImageDraw,
    title: str,
    *,
    dark: bool = False,
    w: int = CANVAS_W,
    h: int = CANVAS_H,
) -> int:
    bar_h = 44
    bar_bg = (34, 38, 46) if dark else (235, 237, 240)
    border = (56, 62, 74) if dark else (206, 210, 218)
    title_fg = (226, 232, 240) if dark else (45, 52, 64)
    draw.rectangle([(0, 0), (w, bar_h)], fill=bar_bg)
    draw.line([(0, bar_h), (w, bar_h)], fill=border, width=2)
    # macOS traffic lights
    for idx, color in enumerate([(239, 95, 89), (245, 190, 79), (97, 197, 84)]):
        cx = 24 + idx * 22
        cy = bar_h // 2
        draw.ellipse([(cx - 6, cy - 6), (cx + 6, cy + 6)], fill=color)
    font = load_font(16, bold=True)
    draw.text((100, 12), title, fill=title_fg, font=font)
    return bar_h


def save_png(img: Image.Image, path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    img.save(path, format="PNG", optimize=True)


# ---------------------------------------------------------------------------
# 1. Documents & PDFs (6 items)
# ---------------------------------------------------------------------------

def generate_documents(root: Path) -> None:
    docs = root / "docs"
    docs.mkdir(parents=True, exist_ok=True)

    write_simple_pdf(
        docs / "acme_invoice_4821.pdf",
        "ACME CLOUD SYSTEMS - INVOICE #INV-4821",
        [
            "Invoice Number: INV-4821",
            "Purchase Order: PO-99214",
            "Issue Date: October 31, 2026",
            "Due Date: November 30, 2026",
            "Bill To: Organize Everything Labs LLC, Austin TX",
            "",
            "Line Items:",
            "1. Dedicated Mac Studio Build Runners (Oct 2026) ............ $1,240.00",
            "2. Encrypted Offsite Backup Storage (4 TB) .................... $320.00",
            "3. Zero-Egress Private Mesh Relay ............................. $280.00",
            "",
            "Total Amount Due: $1,840.00 USD",
            "Remit via ACH to Acme Cloud Systems Treasury (Ref: INV-4821).",
        ],
    )

    write_simple_pdf(
        docs / "q4_canary_postmortem.pdf",
        "Q4 2026 CANARY ROLLOUT POSTMORTEM (INC-5039)",
        [
            "Incident ID: INC-5039",
            "Service: checkout-gateway-v4",
            "Date: November 18, 2026",
            "Severity: SEV-2 (Mitigated in 6 minutes)",
            "",
            "Summary:",
            "During the 10% canary rollout of checkout-gateway-v4, HTTP 503",
            "Service Unavailable errors spiked to 18.4% due to an exhausted",
            "connection pool timeout misconfiguration.",
            "",
            "Timeline:",
            "- 16:22 UTC: Canary error budget burned; red alert triggered.",
            "- 16:24 UTC: Automated rollback restored checkout-gateway-v3.",
            "- 16:28 UTC: Error rate returned to 0.00% across all regions.",
            "",
            "Action Items: Add pre-flight pool sizing gate in CI pipeline.",
        ],
    )

    write_simple_pdf(
        docs / "dental_receipt_oct2026.pdf",
        "BAYVIEW DENTAL CLINIC - PATIENT RECEIPT",
        [
            "Clinic: Bayview Dental Clinic, 412 Marina Blvd",
            "Receipt Date: October 14, 2026",
            "Patient Name: Alex Rivera",
            "Insurance Claim Reference: DEN-77402",
            "",
            "Services Rendered:",
            "- D1110 Routine Adult Prophylaxis Cleaning .................. $145.00",
            "- D0274 Bitewing Digital Radiographs (4 views) .............. $120.00",
            "",
            "Total Paid (HSA Card ending 8821): $265.00",
            "Retain this receipt for annual HSA and tax documentation.",
        ],
    )

    (docs / "project_roadmap.md").write_text(
        """# Organize Everything — Q4 2026 Roadmap

## Core Milestones
- **Local-first Catalog (ADR 0002):** SQLite + FTS5 + `sqlite-vec` indexing files in place with zero duplicate file hoarding.
- **Native Apple Vision OCR:** Accurate text extraction across screenshots and video Segment keyframes.
- **Clipstral MLX Visual Search:** Multimodal image, text, and video Segment similarity search on Apple Silicon.
- **Clef Decision Triage:** Calibrated probability scoring for clutter vs. keeper sorting via local Ollama.
- **Reversible Action Journal (ADR 0005):** Staged Action plans with instant undo and zero hard deletes.
- **Real-Model Eval Harness (`oe-eval`):** Reproducible synthetic Eval corpus + private local Answer key grading.
""",
        encoding="utf-8",
    )

    (docs / "architecture_notes.md").write_text(
        """# Architecture Notes

## Key Boundaries
1. **Index-in-place (ADR 0002):** Never copy source Items into an internal vault; store native locators, Segment timestamps, and Interpretations.
2. **Two-stage Agent Retrieval (ADR 0004):** `search` returns compact Matches; `peek` returns bounded text excerpts, transcripts, Decisions, or JPEG keyframes on demand.
3. **Privacy Boundary (ADR 0006):** All Catalog storage and local Interpreters remain on-host on the Owner's Mac.
4. **RRF Hybrid Fusion:** Combines lexical FTS5 BM25 ranking with Clipstral cosine KNN ranking using Reciprocal Rank Fusion (`k = 60`).
""",
        encoding="utf-8",
    )

    (docs / "grocery_list.txt").write_text(
        """Weekend Grocery List (Trader Joe's & Farmers Market)
- Organic oat milk (2 cartons)
- Country sourdough boule
- Single-origin espresso beans (whole bean)
- Hass avocados (4 ripe)
- Heirloom cherry tomatoes
- Unsalted Kerrygold butter
- Lime sparkling water (12-pack)
- Honeycrisp apples
""",
        encoding="utf-8",
    )


# ---------------------------------------------------------------------------
# 2. Rendered Crisp PNG Screenshots (12 items: 6 Keepers + 6 Clutter)
# ---------------------------------------------------------------------------

def render_receipt_scan(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (242, 240, 234))
    draw = ImageDraw.Draw(img)
    # Paper receipt card
    draw.rounded_rectangle([(180, 30), (780, 570)], radius=12, fill=(255, 255, 255), outline=(210, 206, 198), width=2)
    draw.text((225, 58), "GRAND PACIFIC HOTEL — AUSTIN", fill=(24, 28, 36), font=load_font(26, bold=True))
    draw.text((225, 96), "OFFICIAL FOLIO RECEIPT  |  CONFIRMATION #GPH-61904", fill=(90, 98, 110), font=load_font(16, bold=True))
    draw.line([(220, 128), (740, 128)], fill=(215, 215, 215), width=2)

    rows = [
        ("Guest:", "Alex Rivera"),
        ("Check-in / Check-out:", "Oct 11, 2026 - Oct 14, 2026 (3 Nights)"),
        ("Room 1108 King Deluxe:", "$690.00"),
        ("Austin Occupancy Tax (14.4%):", "$99.50"),
        ("Payment Method:", "Visa Corporate Ending 4242"),
    ]
    y = 152
    for label, val in rows:
        draw.text((225, y), label, fill=(75, 82, 95), font=load_font(19))
        draw.text((490, y), val, fill=(20, 24, 32), font=load_font(19, bold=True))
        y += 50

    draw.line([(220, 420), (740, 420)], fill=(40, 46, 56), width=2)
    draw.text((225, 444), "TOTAL CHARGED:", fill=(20, 24, 32), font=load_font(24, bold=True))
    draw.text((575, 444), "$789.50 USD", fill=(16, 122, 68), font=load_font(28, bold=True))
    draw.text((225, 510), "PAID IN FULL — KEEP FOR EXPENSE REIMBURSEMENT", fill=(100, 108, 120), font=load_font(16))
    save_png(img, path)


def render_whiteboard_diagram(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (250, 251, 253))
    draw = ImageDraw.Draw(img)
    # Subtle grid
    for gx in range(40, CANVAS_W, 40):
        draw.line([(gx, 0), (gx, CANVAS_H)], fill=(238, 241, 246), width=1)
    for gy in range(40, CANVAS_H, 40):
        draw.line([(0, gy), (CANVAS_W, gy)], fill=(238, 241, 246), width=1)

    draw.text((44, 28), "WHITEBOARD ARCHITECTURE: LOCAL CATALOG PIPELINE", fill=(26, 36, 54), font=load_font(26, bold=True))

    boxes = [
        ((50, 120, 270, 240), (226, 240, 255), (42, 108, 200), "Local Sources", "Mac Folders & Media"),
        ((350, 120, 610, 240), (230, 248, 236), (34, 134, 78), "SQLite Catalog", "FTS5 + sqlite-vec"),
        ((690, 120, 910, 240), (244, 235, 255), (112, 66, 190), "MCP Server", "Search + Peek + Plan"),
        ((150, 350, 440, 480), (255, 243, 224), (196, 114, 24), "Clipstral MLX", "Visual & Video Vectors"),
        ((520, 350, 810, 480), (254, 232, 236), (186, 48, 76), "Clef Decision Model", "Clutter vs Keeper Scoring"),
    ]
    for (x1, y1, x2, y2), fill, stroke, heading, sub in boxes:
        draw.rounded_rectangle([(x1, y1), (x2, y2)], radius=14, fill=fill, outline=stroke, width=3)
        draw.text((x1 + 18, y1 + 26), heading, fill=(20, 26, 36), font=load_font(21, bold=True))
        draw.text((x1 + 18, y1 + 66), sub, fill=(65, 74, 88), font=load_font(17))

    # Arrows
    arrow_color = (54, 66, 84)
    draw.line([(270, 180), (350, 180)], fill=arrow_color, width=4)
    draw.polygon([(350, 180), (336, 172), (336, 188)], fill=arrow_color)
    draw.line([(610, 180), (690, 180)], fill=arrow_color, width=4)
    draw.polygon([(690, 180), (676, 172), (676, 188)], fill=arrow_color)
    draw.line([(360, 350), (440, 240)], fill=arrow_color, width=3)
    draw.line([(600, 350), (520, 240)], fill=arrow_color, width=3)

    draw.text((48, 534), "ADR 0002: Index in place — zero duplicate file copies", fill=(80, 88, 102), font=load_font(18, bold=True))
    save_png(img, path)


def render_conference_schedule(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (248, 250, 252))
    draw = ImageDraw.Draw(img)
    draw.rectangle([(0, 0), (CANVAS_W, 112)], fill=(25, 42, 86))
    draw.text((44, 24), "SYSTEMS & LOCAL AI SUMMIT — AUSTIN 2026", fill=(255, 255, 255), font=load_font(28, bold=True))
    draw.text((44, 68), "November 12 - 14, 2026  |  Austin Convention Center  |  Badge #SUM-304B", fill=(190, 210, 245), font=load_font(18))

    sessions = [
        ("09:00 AM", "Room 304B", "Keynote: Local-First Agent Indexes on Apple Silicon"),
        ("10:45 AM", "Room 210A", "Multimodal Retrieval with Clipstral & sqlite-vec"),
        ("01:30 PM", "Room 304B", "Calibrated Decision Models: Non-Generative Triage"),
        ("03:15 PM", "Hall C", "Reversible Action Plans & Safety Journals for Agents"),
        ("05:00 PM", "Terrace", "Lightning Demos: Local Eval Harnesses"),
    ]
    y = 148
    for time_str, room, title in sessions:
        draw.rounded_rectangle([(40, y), (920, y + 70)], radius=10, fill=(255, 255, 255), outline=(216, 222, 232), width=2)
        draw.text((62, y + 20), time_str, fill=(25, 74, 165), font=load_font(20, bold=True))
        draw.text((196, y + 20), room, fill=(100, 110, 126), font=load_font(19, bold=True))
        draw.text((328, y + 20), title, fill=(24, 30, 40), font=load_font(20))
        y += 84
    save_png(img, path)


def render_gtd_dashboard(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (244, 247, 250))
    draw = ImageDraw.Draw(img)
    draw_window_chrome(draw, "GTD Weekly Goals Dashboard — Week 47 (2026)")
    draw.text((46, 72), "WEEKLY PRIORITY GOALS & NEXT ACTIONS", fill=(22, 34, 52), font=load_font(26, bold=True))

    goals = [
        ("[DONE]", (26, 138, 78), "Ship two-tier synthetic & private eval harness (oe-eval)"),
        ("[NEXT]", (32, 98, 204), "Review Q4 Cloud Budget & approve Acme Invoice INV-4821"),
        ("[NEXT]", (32, 98, 204), "Book December 19 flight to Denver (Confirmation window)"),
        ("[WAIT]", (194, 120, 22), "Renew US Passport before January international travel"),
        ("[NEXT]", (32, 98, 204), "Archive 2025 Tax Summary & Bayview Dental HSA receipt"),
    ]
    y = 132
    for badge, color, text in goals:
        draw.rounded_rectangle([(44, y), (916, y + 72)], radius=10, fill=(255, 255, 255), outline=(218, 224, 234), width=2)
        draw.rounded_rectangle([(62, y + 16), (156, y + 54)], radius=6, fill=color)
        draw.text((74, y + 24), badge, fill=(255, 255, 255), font=load_font(17, bold=True))
        draw.text((180, y + 22), text, fill=(28, 34, 46), font=load_font(21))
        y += 88
    save_png(img, path)


def render_canary_503_screenshot(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (18, 22, 30))
    draw = ImageDraw.Draw(img)
    draw_window_chrome(draw, "Prod Monitor — checkout-gateway-v4 (Canary Alert)", dark=True)

    # Red alert banner
    draw.rounded_rectangle([(36, 66), (924, 146)], radius=10, fill=(168, 24, 34), outline=(240, 82, 88), width=3)
    draw.text((58, 82), "CRITICAL ALERT: CANARY DEPLOYMENT ERROR 503", fill=(255, 255, 255), font=load_font(26, bold=True))
    draw.text((58, 116), "Service: checkout-gateway-v4  |  Error Rate: 18.4%  |  Latency p99: 4,210 ms", fill=(255, 224, 224), font=load_font(17))

    # Chart panel
    draw.rounded_rectangle([(36, 170), (924, 520)], radius=10, fill=(26, 32, 44), outline=(58, 68, 86), width=2)
    draw.text((58, 188), "HTTP 503 Error Spike (Requests / sec)", fill=(220, 228, 240), font=load_font(20, bold=True))

    bars = [12, 14, 15, 11, 18, 22, 95, 188, 240, 260, 245, 210, 42, 16]
    base_y = 480
    for idx, val in enumerate(bars):
        x1 = 70 + idx * 58
        x2 = x1 + 40
        color = (232, 62, 68) if val > 80 else (64, 188, 126)
        draw.rectangle([(x1, base_y - val), (x2, base_y)], fill=color)

    draw.text((58, 540), "Incident #5039  |  Recommended Action: Rollback canary traffic to v3", fill=(246, 188, 92), font=load_font(19, bold=True))
    save_png(img, path)


def render_tax_summary(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (248, 249, 251))
    draw = ImageDraw.Draw(img)
    draw.rectangle([(0, 0), (CANVAS_W, 92)], fill=(30, 58, 76))
    draw.text((44, 28), "TAX SUMMARY 2025 REFERENCE — CPA PACKET #TAX-2025-883", fill=(255, 255, 255), font=load_font(25, bold=True))

    rows = [
        ("Tax Year:", "2025 Federal & California Filing"),
        ("Form 1099-INT (Treasury Interest):", "$2,145.80"),
        ("Form 1099-DIV (Index Dividends):", "$4,890.15"),
        ("Q4 Federal Estimated Payment:", "$6,500.00 (EFTPS Confirmed)"),
        ("HSA Qualified Medical Receipts:", "$1,420.00"),
        ("CPA Contact:", "Summit Ridge Tax Advisory — Reference TAX-2025-883"),
    ]
    y = 128
    for label, value in rows:
        draw.rounded_rectangle([(44, y), (916, y + 60)], radius=8, fill=(255, 255, 255), outline=(218, 224, 232), width=2)
        draw.text((64, y + 18), label, fill=(65, 76, 90), font=load_font(19, bold=True))
        draw.text((440, y + 18), value, fill=(20, 26, 36), font=load_font(19))
        y += 72
    save_png(img, path)


def render_fast_speedtest(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (255, 255, 255))
    draw = ImageDraw.Draw(img)
    draw_window_chrome(draw, "fast.com — Internet Speed Test")
    draw.text((385, 84), "FAST.com", fill=(220, 32, 42), font=load_font(38, bold=True))
    draw.text((290, 152), "Your Internet speed is", fill=(60, 64, 72), font=load_font(34))
    draw.text((260, 220), "142", fill=(18, 22, 28), font=load_font(160, bold=True))
    draw.text((575, 275), "Mbps", fill=(45, 50, 58), font=load_font(56, bold=True))
    draw.text((250, 446), "Latency: 11 ms (Unloaded)   |   Upload: 38 Mbps", fill=(96, 102, 114), font=load_font(22))
    draw.text((320, 498), "Server: Austin, TX — Temporary Speed Check", fill=(140, 146, 156), font=load_font(18))
    save_png(img, path)


def render_update_progress(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (228, 232, 238))
    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle([(170, 120), (790, 480)], radius=18, fill=(252, 252, 254), outline=(192, 198, 208), width=2)
    draw.text((230, 168), "Software Update", fill=(24, 28, 36), font=load_font(30, bold=True))
    draw.text((230, 218), "Installing system update... 47% complete", fill=(68, 76, 88), font=load_font(22))

    # Progress bar
    draw.rounded_rectangle([(230, 282), (730, 314)], radius=14, fill=(224, 228, 236))
    draw.rounded_rectangle([(230, 282), (465, 314)], radius=14, fill=(44, 122, 242))

    draw.text((230, 344), "About 12 minutes remaining. Your Mac will restart automatically.", fill=(104, 112, 126), font=load_font(18))
    draw.rounded_rectangle([(600, 408), (730, 448)], radius=8, fill=(235, 238, 244), outline=(196, 202, 212), width=2)
    draw.text((634, 418), "Cancel", fill=(52, 58, 68), font=load_font(18, bold=True))
    save_png(img, path)


def render_debug_stacktrace(path: Path, *, variant: int) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (22, 24, 30))
    draw = ImageDraw.Draw(img)
    draw_window_chrome(draw, "zsh — cargo test --lib (debug temp)", dark=True)

    lines = [
        ("$ cargo check --all-targets", (148, 214, 152)),
        ("   Compiling organize-everything v0.1.0", (170, 178, 192)),
        ("error[E0382]: borrow of moved value: `catalog_handle`", (248, 96, 96)),
        ("  --> src/catalog/sync.rs:214:19", (112, 180, 246)),
        ("   |", (112, 180, 246)),
        ("208 |     let catalog_handle = Catalog::open(&tmp_path)?;", (224, 228, 236)),
        ("    |         -------------- move occurs because value has type `Catalog`", (245, 196, 98)),
        ("211 |     dispatch_worker(catalog_handle);", (224, 228, 236)),
        ("    |                     -------------- value moved here", (245, 196, 98)),
        ("214 |     println!(\"{}\", catalog_handle.count());", (224, 228, 236)),
        ("    |                   ^^^^^^^^^^^^^^ value borrowed here after move", (248, 96, 96)),
    ]
    if variant == 2:
        lines.append(("warning: unused variable: `retry_count` in src/catalog/sync.rs:198", (245, 196, 98)))
        lines.append(("error: aborting due to 1 previous error; 1 warning emitted", (248, 96, 96)))
    else:
        lines.append(("error: could not compile `organize-everything` due to 1 previous error", (248, 96, 96)))

    y = 70
    font = load_font(18, mono=True)
    for text, color in lines:
        draw.text((30, y), text, fill=color, font=font)
        y += 36
    save_png(img, path)


def render_empty_terminal(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (20, 22, 27))
    draw = ImageDraw.Draw(img)
    draw_window_chrome(draw, "zsh — 80x24", dark=True)
    draw.text((34, 78), "Last login: Thu Nov 26 14:22:09 on ttys004", fill=(150, 158, 172), font=load_font(19, mono=True))
    draw.text((34, 118), "alex@macbook-pro ~ % ", fill=(128, 222, 146), font=load_font(20, mono=True))
    draw.rectangle([(324, 118), (338, 142)], fill=(216, 222, 232))
    save_png(img, path)


def render_wifi_popup(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (220, 225, 232))
    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle([(230, 140), (730, 450)], radius=18, fill=(252, 252, 254), outline=(188, 194, 206), width=2)
    # Warning badge
    draw.polygon([(480, 174), (446, 236), (514, 236)], fill=(242, 176, 44))
    draw.text((474, 192), "!", fill=(255, 255, 255), font=load_font(34, bold=True))
    draw.text((348, 258), "Wi-Fi Disconnected", fill=(24, 28, 36), font=load_font(28, bold=True))
    draw.text((294, 304), "No Internet Connection — Network Unreachable", fill=(94, 102, 116), font=load_font(18))

    draw.rounded_rectangle([(318, 366), (458, 412)], radius=8, fill=(235, 238, 244), outline=(196, 202, 212), width=2)
    draw.text((356, 378), "Dismiss", fill=(54, 60, 72), font=load_font(19, bold=True))
    draw.rounded_rectangle([(498, 366), (638, 412)], radius=8, fill=(44, 122, 242))
    draw.text((544, 378), "Retry", fill=(255, 255, 255), font=load_font(19, bold=True))
    save_png(img, path)


def generate_screenshots(root: Path) -> None:
    shots = root / "screenshots"
    shots.mkdir(parents=True, exist_ok=True)

    # Keepers (6)
    render_receipt_scan(shots / "Receipt Scan 2026-10-14.png")
    render_whiteboard_diagram(shots / "Whiteboard Architecture Diagram.png")
    render_conference_schedule(shots / "Conference Schedule Austin 2026.png")
    render_gtd_dashboard(shots / "GTD Weekly Goals Dashboard.png")
    render_canary_503_screenshot(
        shots / f"Screenshot 2026-11-18 at 9.42.10{NARROW_NO_BREAK_SPACE}AM.png"
    )
    render_tax_summary(shots / "Tax Summary 2025 Reference.png")

    # Clutter (6)
    render_fast_speedtest(
        shots / f"Screenshot 2026-11-25 at 1.07.51{NARROW_NO_BREAK_SPACE}PM.png"
    )
    render_update_progress(
        shots / f"Screenshot 2026-11-26 at 2.15.04{NARROW_NO_BREAK_SPACE}PM.png"
    )
    render_debug_stacktrace(shots / "debug_stacktrace_tmp_01.png", variant=1)
    render_debug_stacktrace(shots / "debug_stacktrace_tmp_02.png", variant=2)
    render_empty_terminal(shots / "empty_terminal_tab.png")
    render_wifi_popup(shots / "wifi_disconnected_popup.png")


# ---------------------------------------------------------------------------
# 3. Visually Distinct Synthetic Scenes / Photos (3 items)
# ---------------------------------------------------------------------------

def draw_qr_matrix(
    draw: ImageDraw.ImageDraw,
    origin_x: int,
    origin_y: int,
    cell: int,
    seed: str,
    modules: int = 21,
) -> None:
    pad = cell
    size = modules * cell
    draw.rectangle(
        [(origin_x - pad, origin_y - pad), (origin_x + size + pad, origin_y + size + pad)],
        fill=(255, 255, 255),
    )

    def draw_finder(mx: int, my: int) -> None:
        for r in range(7):
            for c in range(7):
                on = (
                    r in (0, 6)
                    or c in (0, 6)
                    or (2 <= r <= 4 and 2 <= c <= 4)
                )
                if on:
                    x1 = origin_x + (mx + c) * cell
                    y1 = origin_y + (my + r) * cell
                    draw.rectangle([(x1, y1), (x1 + cell - 1, y1 + cell - 1)], fill=(0, 0, 0))

    draw_finder(0, 0)
    draw_finder(modules - 7, 0)
    draw_finder(0, modules - 7)

    digest = hashlib.sha256(seed.encode("utf-8")).digest()
    for r in range(modules):
        for c in range(modules):
            in_tl = r < 8 and c < 8
            in_tr = r < 8 and c >= modules - 8
            in_bl = r >= modules - 8 and c < 8
            if in_tl or in_tr or in_bl:
                continue
            bit_idx = (r * modules + c) % (len(digest) * 8)
            bit = (digest[bit_idx // 8] >> (bit_idx % 8)) & 1
            if bit:
                x1 = origin_x + c * cell
                y1 = origin_y + r * cell
                draw.rectangle([(x1, y1), (x1 + cell - 1, y1 + cell - 1)], fill=(0, 0, 0))


def render_sunset_mountain(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H))
    draw = ImageDraw.Draw(img)

    # Warm orange/magenta/purple sunset gradient sky
    for y in range(0, 410):
        t = y / 410.0
        r = int(42 + 210 * t)
        g = int(28 + 112 * (t ** 1.2))
        b = int(96 + 40 * math.sin(t * math.pi) - 60 * t)
        draw.line([(0, y), (CANVAS_W, y)], fill=(max(0, min(255, r)), max(0, min(255, g)), max(0, min(255, b))))

    # Glowing sun near horizon
    draw.ellipse([(390, 210), (570, 390)], fill=(255, 224, 118))
    draw.ellipse([(412, 232), (548, 368)], fill=(255, 245, 186))

    # Distant mountain range
    draw.polygon(
        [(0, 410), (140, 260), (290, 360), (470, 235), (650, 355), (820, 245), (960, 360), (960, 410)],
        fill=(62, 36, 74),
    )
    # Foreground mountain silhouettes
    draw.polygon(
        [(0, 430), (190, 295), (370, 420), (590, 280), (775, 410), (960, 315), (960, 430)],
        fill=(28, 18, 42),
    )

    # Lake reflection
    for y in range(410, CANVAS_H):
        t = (y - 410) / (CANVAS_H - 410)
        r = int(170 * (1 - t) + 26 * t)
        g = int(84 * (1 - t) + 20 * t)
        b = int(78 * (1 - t) + 46 * t)
        draw.line([(0, y), (CANVAS_W, y)], fill=(r, g, b))

    # Shimmering sun reflection stripes on water
    for i in range(14):
        ry = 422 + i * 12
        half_w = max(12, 76 - i * 4)
        draw.line([(480 - half_w, ry), (480 + half_w, ry)], fill=(255, 210, 120), width=3)

    save_png(img, path)


def render_qr_terminal_demo(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (18, 22, 28))
    draw = ImageDraw.Draw(img)
    draw_window_chrome(draw, "oe pair — Local Device Pairing Terminal", dark=True)

    draw.text((46, 86), "$ oe mcp pair --device ipad-pro", fill=(124, 224, 154), font=load_font(22, mono=True))
    draw.text((46, 134), "Scan QR code on your local network", fill=(230, 236, 244), font=load_font(24, bold=True))
    draw.text((46, 182), "PAIRING TOKEN: PAIR-9041", fill=(250, 206, 92), font=load_font(26, bold=True))
    draw.text((46, 236), "Local-only mTLS handshake (ADR 0006)", fill=(154, 166, 184), font=load_font(19))
    draw.text((46, 276), "Expires in 04:52", fill=(154, 166, 184), font=load_font(19))

    draw_qr_matrix(draw, 580, 130, 13, "OE-9041-PAIRING")
    save_png(img, path)


def render_red_sports_car(path: Path) -> None:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), (14, 24, 48))
    draw = ImageDraw.Draw(img)

    # Midnight blue backdrop gradient
    for y in range(0, 410):
        t = y / 410.0
        draw.line([(0, y), (CANVAS_W, y)], fill=(int(10 + 18 * t), int(20 + 34 * t), int(48 + 48 * t)))

    # Road
    draw.rectangle([(0, 410), (CANVAS_W, CANVAS_H)], fill=(38, 42, 50))
    for x in range(40, CANVAS_W, 130):
        draw.rectangle([(x, 500), (x + 70, 514)], fill=(242, 204, 68))

    # Ground shadow
    draw.ellipse([(140, 415), (820, 470)], fill=(18, 20, 26))

    # Bright red sports car body
    body_pts = [
        (145, 395),
        (160, 340),
        (275, 316),
        (395, 250),
        (600, 250),
        (735, 314),
        (828, 342),
        (835, 398),
    ]
    draw.polygon(body_pts, fill=(224, 28, 36), outline=(148, 12, 18))

    # Lower side trim
    draw.rectangle([(165, 386), (820, 404)], fill=(170, 16, 24))

    # Windshield & cabin glass
    draw.polygon([(315, 314), (408, 264), (584, 264), (668, 314)], fill=(42, 62, 92))
    draw.line([(492, 264), (484, 314)], fill=(22, 32, 48), width=6)

    # Headlight & taillight
    draw.polygon([(788, 336), (830, 346), (824, 368), (780, 362)], fill=(255, 244, 170))
    draw.rectangle([(150, 344), (176, 364)], fill=(255, 90, 72))

    # Wheels
    for cx in (285, 695):
        draw.ellipse([(cx - 56, 356), (cx + 56, 468)], fill=(20, 22, 26), outline=(56, 60, 68), width=4)
        draw.ellipse([(cx - 32, 380), (cx + 32, 444)], fill=(198, 206, 218))
        draw.ellipse([(cx - 12, 400), (cx + 12, 424)], fill=(214, 34, 42))

    save_png(img, path)


def render_ocean_lighthouse(path: Path) -> None:
    """Purely visual (text-free) red-and-white striped lighthouse shining a yellow beam over blue ocean."""
    img = Image.new("RGB", (CANVAS_W, CANVAS_H))
    draw = ImageDraw.Draw(img)

    # Deep twilight navy sky gradient
    for y in range(0, 390):
        t = y / 390.0
        r = int(12 + 20 * t)
        g = int(22 + 38 * t)
        b = int(58 + 56 * t)
        draw.line([(0, y), (CANVAS_W, y)], fill=(r, g, b))

    # Pale moon in upper-left sky
    draw.ellipse([(110, 62), (186, 138)], fill=(244, 246, 224))

    # Glowing yellow lighthouse beam sweeping across the right sky
    beam_pts = [(480, 175), (960, 80), (960, 275), (480, 195)]
    draw.polygon(beam_pts, fill=(248, 226, 120))
    inner_beam_pts = [(480, 180), (960, 130), (960, 225), (480, 190)]
    draw.polygon(inner_beam_pts, fill=(255, 245, 175))

    # Ocean water with wave bands
    for y in range(390, CANVAS_H):
        t = (y - 390) / (CANVAS_H - 390)
        r = int(14 + 10 * (1 - t))
        g = int(56 + 34 * (1 - t))
        b = int(128 + 48 * (1 - t))
        draw.line([(0, y), (CANVAS_W, y)], fill=(r, g, b))

    for row in range(6):
        wy = 415 + row * 30
        for wx in range((row % 2) * 50, CANVAS_W, 110):
            draw.arc([(wx, wy), (wx + 80, wy + 22)], start=195, end=345, fill=(140, 204, 246), width=3)

    # Dark rocky peninsula supporting the lighthouse
    draw.polygon(
        [(260, 445), (345, 375), (440, 355), (535, 365), (610, 405), (660, 455), (240, 455)],
        fill=(44, 48, 56),
    )

    # Red-and-white horizontally striped lighthouse tower
    stripes = [
        (360, 322, (218, 36, 42)),
        (322, 286, (248, 248, 250)),
        (286, 252, (218, 36, 42)),
        (252, 220, (248, 248, 250)),
    ]
    for y_bot, y_top, color in stripes:
        t_bot = (360 - y_bot) / 140.0
        t_top = (360 - y_top) / 140.0
        hw_bot = int(46 - 14 * t_bot)
        hw_top = int(46 - 14 * t_top)
        draw.polygon(
            [(460 - hw_bot, y_bot), (460 + hw_bot, y_bot), (460 + hw_top, y_top), (460 - hw_top, y_top)],
            fill=color,
        )

    # Lantern room + red conical cap
    draw.rectangle([(424, 206), (496, 220)], fill=(32, 36, 44))
    draw.rectangle([(432, 166), (488, 206)], fill=(255, 242, 150), outline=(32, 36, 44), width=3)
    draw.polygon([(422, 166), (498, 166), (460, 128)], fill=(208, 30, 38))

    save_png(img, path)


def generate_photos(root: Path) -> None:
    photos = root / "photos"
    photos.mkdir(parents=True, exist_ok=True)
    render_sunset_mountain(photos / "sunset_mountain_landscape.png")
    render_qr_terminal_demo(photos / "qr_code_terminal_demo.png")
    render_red_sports_car(photos / "red_sports_car_poster.png")
    render_ocean_lighthouse(photos / "ocean_lighthouse_art.png")


# ---------------------------------------------------------------------------
# 4. Videos & Audio-only MP4 (3 items via ffmpeg)
# ---------------------------------------------------------------------------

def render_video_slide(
    bg: tuple[int, int, int],
    accent: tuple[int, int, int],
    heading: str,
    subheading: str,
    footer: str,
    *,
    with_qr_seed: str | None = None,
    with_error_bars: bool = False,
) -> Image.Image:
    img = Image.new("RGB", (CANVAS_W, CANVAS_H), bg)
    draw = ImageDraw.Draw(img)

    draw.rectangle([(0, 0), (CANVAS_W, 110)], fill=accent)
    draw.text((44, 34), heading, fill=(255, 255, 255), font=load_font(34, bold=True))

    if with_qr_seed:
        draw.text((48, 178), subheading, fill=(255, 255, 255), font=load_font(30, bold=True))
        draw.text((48, 240), footer, fill=(216, 226, 240), font=load_font(22))
        draw_qr_matrix(draw, 580, 160, 14, with_qr_seed)
    else:
        draw.text((48, 156), subheading, fill=(255, 255, 255), font=load_font(32, bold=True))
        if with_error_bars:
            bars = [24, 32, 40, 180, 230, 250, 240, 210, 195]
            for idx, val in enumerate(bars):
                x1 = 68 + idx * 90
                draw.rectangle([(x1, 480 - val), (x1 + 58, 480)], fill=(255, 196, 86))
        draw.text((48, 520), footer, fill=(235, 240, 248), font=load_font(22, bold=True))
    return img


def encode_slides_video(slides: Sequence[tuple[Image.Image, int]], out_path: Path) -> None:
    """Encodes a list of (PIL Image, duration_secs) into a compact deterministic H.264 video."""
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="oe-eval-vid-") as td:
        td_path = Path(td)
        cmd: list[str] = ["ffmpeg", "-y", "-v", "error"]
        filter_inputs: list[str] = []
        for idx, (img, dur_secs) in enumerate(slides):
            slide_path = td_path / f"slide_{idx:02d}.png"
            img.save(slide_path, format="PNG")
            cmd.extend(["-loop", "1", "-framerate", "2", "-t", str(dur_secs), "-i", str(slide_path)])
            filter_inputs.append(f"[{idx}:v]")

        filter_complex = (
            f"{''.join(filter_inputs)}concat=n={len(slides)}:v=1:a=0,fps=2,format=yuv420p[v]"
        )
        cmd.extend([
            "-filter_complex",
            filter_complex,
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "28",
            "-movflags",
            "+faststart",
            "-fflags",
            "+bitexact",
            "-flags:v",
            "+bitexact",
            "-metadata",
            "creation_time=2026-11-18T16:22:56Z",
            str(out_path),
        ])
        subprocess.run(cmd, check=True)


SAY_BIN = Path("/usr/bin/say")
BUNDLED_SPEECH_CLIP_SHA256 = (
    "07398ab8204577f2499aa03a3348aa19ee36423b6606864f4812e9bbc85c591e"
)


def _validate_bundled_spoken_clip(clip_path: Path) -> None:
    if not clip_path.is_file():
        raise SystemExit(
            "ERROR: /usr/bin/say is unavailable on this platform and no prebuilt "
            f"spoken clip was found at {clip_path}; refusing to generate a sine-wave placeholder."
        )
    data = clip_path.read_bytes()
    size = len(data)
    if size < 16:
        raise SystemExit(
            f"ERROR: Bundled spoken clip at {clip_path} is empty or truncated ({size} bytes)."
        )
    if data[4:8] != b"ftyp":
        raise SystemExit(
            f"ERROR: Bundled spoken clip at {clip_path} is not a valid MP4 container (missing ftyp box)."
        )
    digest = hashlib.sha256(data).hexdigest()
    if digest != BUNDLED_SPEECH_CLIP_SHA256:
        raise SystemExit(
            f"ERROR: Bundled spoken clip at {clip_path} failed SHA-256 verification "
            f"(got {digest}, expected {BUNDLED_SPEECH_CLIP_SHA256}); refusing to reuse an "
            "unverified or tampered audio clip."
        )
    if shutil.which("ffprobe"):
        probe = subprocess.run(
            [
                "ffprobe",
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_streams",
                "-show_format",
                str(clip_path),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if probe.returncode != 0:
            raise SystemExit(
                f"ERROR: Bundled spoken clip at {clip_path} failed ffprobe validation: {probe.stderr.strip()}"
            )
        try:
            info = json.loads(probe.stdout)
        except json.JSONDecodeError as exc:
            raise SystemExit(
                f"ERROR: Failed to parse ffprobe output for bundled spoken clip {clip_path}: {exc}"
            ) from exc
        streams = info.get("streams", [])
        has_audio = any(isinstance(s, dict) and s.get("codec_type") == "audio" for s in streams)
        duration = float(info.get("format", {}).get("duration", 0.0) or 0.0)
        if not has_audio or duration < 0.5:
            raise SystemExit(
                f"ERROR: Bundled spoken clip at {clip_path} must contain a valid spoken audio track "
                f"(has_audio={has_audio}, duration={duration:.2f}s)."
            )


def encode_audio_only_mp4(
    out_path: Path,
    spoken_text: str = "Quarterly reimbursement ledger approved for November travel. Reference forty two.",
) -> None:
    """Generates a tiny spoken AAC audio-only .mp4 using macOS /usr/bin/say, or copies
    the validated committed spoken clip when /usr/bin/say is unavailable (never emits a sine wave)."""
    out_path.parent.mkdir(parents=True, exist_ok=True)
    if SAY_BIN.is_file():
        with tempfile.TemporaryDirectory(prefix="oe-eval-say-") as td:
            aiff_path = Path(td) / "speech.aiff"
            subprocess.run([str(SAY_BIN), "-o", str(aiff_path), spoken_text], check=True)
            cmd = [
                "ffmpeg",
                "-y",
                "-v",
                "error",
                "-i",
                str(aiff_path),
                "-vn",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-c:a",
                "aac",
                "-b:a",
                "32k",
                "-movflags",
                "+faststart",
                "-fflags",
                "+bitexact",
                "-flags:a",
                "+bitexact",
                "-metadata",
                "creation_time=2026-11-18T16:22:56Z",
                str(out_path),
            ]
            subprocess.run(cmd, check=True)
            return

    committed_clip = (
        Path(__file__).resolve().parent / "corpus" / "media" / "telegram_voice_export.mp4"
    )
    _validate_bundled_spoken_clip(committed_clip)
    if committed_clip.resolve() != out_path.resolve():
        shutil.copy2(committed_clip, out_path)


def generate_media(root: Path) -> None:
    media = root / "media"
    media.mkdir(parents=True, exist_ok=True)

    # 45-second multi-scene macOS Screen Recording with U+202F narrow no-break space
    # 0-15s: Green staging deploy healthy screen
    # 15-30s: Dark crimson FAILED CANARY 503 ERROR screen with glowing yellow bar graph (no color/chart words on slide)
    # 30-45s: Blue ROLLBACK COMPLETE screen
    screen_rec_slides = [
        (
            render_video_slide(
                bg=(18, 72, 46),
                accent=(22, 128, 72),
                heading="STAGING DEPLOY — ALL SERVICES 200 OK",
                subheading="checkout-gateway-v3  |  Zero Errors  |  p99 42 ms",
                footer="Scene 1 (0s - 15s)  |  Baseline Traffic Nominal",
            ),
            15,
        ),
        (
            render_video_slide(
                bg=(132, 18, 28),
                accent=(198, 28, 38),
                heading="FAILED CANARY 503 ERROR",
                subheading="CHECKOUT GATEWAY INCIDENT 5039  |  18.4% TIMEOUTS",
                footer="Scene 2 (15s - 30s)  |  HTTP STATUS 503",
                with_error_bars=True,
            ),
            15,
        ),
        (
            render_video_slide(
                bg=(20, 48, 96),
                accent=(32, 88, 176),
                heading="ROLLBACK COMPLETE — TRAFFIC RESTORED",
                subheading="checkout-gateway-v3 Active  |  Error Rate 0.00%",
                footer="Scene 3 (30s - 45s)  |  Incident Mitigated Safely",
            ),
            15,
        ),
    ]
    encode_slides_video(
        screen_rec_slides,
        media / f"Screen Recording 2026-11-18 at 4.22.56{NARROW_NO_BREAK_SPACE}PM.mov",
    )

    # 36-second product demo clip: 0-12s dashboard, 12-24s AURORA BILLING LEDGER 7742, 24-36s export complete
    demo_slides = [
        (
            render_video_slide(
                bg=(28, 30, 62),
                accent=(74, 58, 168),
                heading="WELCOME TO ORGANIZE EVERYTHING",
                subheading="LOCAL PRIVATE AGENT CATALOG DASHBOARD",
                footer="Scene 1 (0s - 12s)  |  Apple Silicon Native Indexing",
            ),
            12,
        ),
        (
            render_video_slide(
                bg=(22, 28, 38),
                accent=(20, 120, 138),
                heading="AURORA BILLING LEDGER 7742",
                subheading="QUARTERLY LEDGER SYNC — REF 7742",
                footer="Scene 2 (12s - 24s)  |  Verified Financial Snapshot",
                with_qr_seed="AURORA-BILLING-7742",
            ),
            12,
        ),
        (
            render_video_slide(
                bg=(24, 54, 48),
                accent=(30, 132, 104),
                heading="EXPORT COMPLETE — ARCHIVE VERIFIED",
                subheading="ALL RECORDS SYNCED WITH ZERO ERRORS",
                footer="Scene 3 (24s - 36s)  |  Export Finished",
            ),
            12,
        ),
    ]
    encode_slides_video(demo_slides, media / "product_demo_clip.mp4")

    # Spoken audio-only .mp4 verifying zero-error sync AND real speech transcription evals
    encode_audio_only_mp4(
        media / "telegram_voice_export.mp4",
        spoken_text="Quarterly reimbursement ledger approved for November travel. Reference forty two.",
    )


# ---------------------------------------------------------------------------
# Entrypoint
# ---------------------------------------------------------------------------

MANIFEST_NAME = ".oe_eval_corpus_manifest.json"
MANIFEST_GENERATOR = "organize-everything/evals/build_corpus.py"


def _expected_corpus_rel_paths() -> list[str]:
    return sorted([
        "docs/acme_invoice_4821.pdf",
        "docs/architecture_notes.md",
        "docs/dental_receipt_oct2026.pdf",
        "docs/grocery_list.txt",
        "docs/project_roadmap.md",
        "docs/q4_canary_postmortem.pdf",
        "screenshots/Conference Schedule Austin 2026.png",
        "screenshots/GTD Weekly Goals Dashboard.png",
        "screenshots/Receipt Scan 2026-10-14.png",
        f"screenshots/Screenshot 2026-11-18 at 9.42.10{NARROW_NO_BREAK_SPACE}AM.png",
        f"screenshots/Screenshot 2026-11-25 at 1.07.51{NARROW_NO_BREAK_SPACE}PM.png",
        f"screenshots/Screenshot 2026-11-26 at 2.15.04{NARROW_NO_BREAK_SPACE}PM.png",
        "screenshots/Tax Summary 2025 Reference.png",
        "screenshots/Whiteboard Architecture Diagram.png",
        "screenshots/debug_stacktrace_tmp_01.png",
        "screenshots/debug_stacktrace_tmp_02.png",
        "screenshots/empty_terminal_tab.png",
        "screenshots/wifi_disconnected_popup.png",
        "photos/ocean_lighthouse_art.png",
        "photos/qr_code_terminal_demo.png",
        "photos/red_sports_car_poster.png",
        "photos/sunset_mountain_landscape.png",
        f"media/Screen Recording 2026-11-18 at 4.22.56{NARROW_NO_BREAK_SPACE}PM.mov",
        "media/product_demo_clip.mp4",
        "media/telegram_voice_export.mp4",
    ])


def _load_and_validate_manifest(manifest_path: Path) -> list[str]:
    if not manifest_path.exists() and not manifest_path.is_symlink():
        return []
    if manifest_path.is_symlink() or not manifest_path.is_file():
        raise SystemExit(
            f"ERROR: Existing manifest {manifest_path} is not a regular file; refusing to continue."
        )
    try:
        raw = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise SystemExit(
            f"ERROR: Corrupt or unreadable corpus manifest at {manifest_path}: {exc}"
        ) from exc

    if not isinstance(raw, dict):
        raise SystemExit(
            f"ERROR: Invalid corpus manifest at {manifest_path}: expected a JSON object."
        )
    allowed_keys = {"schema_version", "generator", "files"}
    unexpected_keys = set(raw.keys()) - allowed_keys
    if unexpected_keys:
        raise SystemExit(
            f"ERROR: Unrecognized corpus manifest at {manifest_path}: unexpected key(s) "
            f"{', '.join(sorted(unexpected_keys))}."
        )
    if "generator" in raw and raw["generator"] != MANIFEST_GENERATOR:
        raise SystemExit(
            f"ERROR: Unrecognized corpus manifest generator at {manifest_path}: "
            f"{raw['generator']!r} (expected {MANIFEST_GENERATOR!r})."
        )
    if raw.get("schema_version") != "1":
        raise SystemExit(
            f"ERROR: Unsupported or missing schema_version in corpus manifest {manifest_path}: "
            f"{raw.get('schema_version')!r}."
        )
    raw_files = raw.get("files")
    if not isinstance(raw_files, list) or not all(
        isinstance(rel, str)
        and rel.strip()
        and not Path(rel).is_absolute()
        and ".." not in Path(rel).parts
        for rel in raw_files
    ):
        raise SystemExit(
            f"ERROR: Invalid 'files' list in corpus manifest {manifest_path}: "
            "expected a list of safe relative path strings."
        )
    return list(raw_files)


def _preflight_output_dir(
    out_dir: Path,
    new_rel_paths: list[str],
    tracked_files: set[str],
) -> None:
    if not out_dir.exists() and not out_dir.is_symlink():
        return
    if not out_dir.is_dir():
        raise SystemExit(
            f"ERROR: Output path {out_dir} exists and is not a directory."
        )

    resolved_out = out_dir.resolve()
    planned_parents_set: set[str] = set()
    for rel in new_rel_paths:
        parent = Path(rel).parent
        while parent != Path("."):
            planned_parents_set.add(parent.as_posix())
            parent = parent.parent
    planned_parents = sorted(planned_parents_set)

    symlink_parents: list[str] = []
    blocked_dirs: list[str] = []
    for parent_rel in planned_parents:
        parent_path = out_dir / parent_rel
        if parent_path.is_symlink():
            symlink_parents.append(parent_rel)
        elif parent_path.exists():
            if not parent_path.is_dir():
                blocked_dirs.append(parent_rel)
            else:
                resolved_parent = parent_path.resolve()
                if resolved_out != resolved_parent and resolved_out not in resolved_parent.parents:
                    symlink_parents.append(parent_rel)
    if symlink_parents:
        raise SystemExit(
            f"ERROR: Refusing to build corpus in {out_dir}: planned parent directory path(s) "
            f"are symlinks or resolve outside output directory: {', '.join(symlink_parents)}"
        )
    if blocked_dirs:
        raise SystemExit(
            f"ERROR: Refusing to build corpus in {out_dir}: planned parent directory path(s) "
            f"occupied by non-directory file(s): {', '.join(blocked_dirs)}"
        )

    dir_targets: list[str] = []
    unsafe_symlinks: list[str] = []
    non_regular_targets: list[str] = []
    collisions: list[str] = []
    for rel in new_rel_paths:
        target = out_dir / rel
        if not os.path.lexists(target):
            continue
        st = os.lstat(target)
        if stat.S_ISDIR(st.st_mode):
            dir_targets.append(rel)
            continue
        if stat.S_ISLNK(st.st_mode):
            resolved_target = target.resolve()
            if resolved_out not in resolved_target.parents:
                unsafe_symlinks.append(rel)
            else:
                non_regular_targets.append(rel)
            continue
        if not stat.S_ISREG(st.st_mode):
            non_regular_targets.append(rel)
            continue
        if rel not in tracked_files:
            collisions.append(rel)

    if dir_targets:
        raise SystemExit(
            f"ERROR: Refusing to build corpus in {out_dir}: target file path(s) "
            f"occupied by directory: {', '.join(dir_targets)}"
        )
    if unsafe_symlinks:
        raise SystemExit(
            f"ERROR: Refusing to build corpus in {out_dir}: target file path(s) "
            f"are symlinks resolving outside output directory: {', '.join(unsafe_symlinks)}"
        )
    if non_regular_targets:
        raise SystemExit(
            f"ERROR: Refusing to build corpus in {out_dir}: target file path(s) "
            f"are not regular files (symlink, FIFO, socket, or device): {', '.join(non_regular_targets)}"
        )
    if collisions:
        raise SystemExit(
            f"ERROR: Refusing to overwrite existing unmanaged file(s) in {out_dir} "
            f"(not listed in {MANIFEST_NAME}): {', '.join(collisions)}"
        )


def _atomic_copy_file(src: Path, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".oe_tmp_", dir=str(dest.parent))
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        shutil.copy2(src, tmp_path)
        os.replace(tmp_path, dest)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def _atomic_write_text(dest: Path, text: str) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".oe_tmp_", dir=str(dest.parent))
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        tmp_path.write_text(text, encoding="utf-8")
        os.replace(tmp_path, dest)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def build_corpus(out_dir: Path, *, clean: bool = True) -> tuple[int, int]:
    """Generates corpus files atomically via a staging directory without touching out_dir on error."""
    manifest_path = out_dir / MANIFEST_NAME
    new_rel_paths = _expected_corpus_rel_paths()
    new_rel_set = set(new_rel_paths)

    # Pre-flight validation BEFORE creating or modifying anything in out_dir.
    old_files = _load_and_validate_manifest(manifest_path) if out_dir.is_dir() else []
    tracked_files = set(old_files)
    _preflight_output_dir(out_dir, new_rel_paths, tracked_files)

    # Stage all generated assets in an isolated temporary directory first so any generator
    # or ffmpeg failure leaves out_dir completely untouched for clean retries.
    staging_dir = Path(tempfile.mkdtemp(prefix="oe-eval-corpus-stage-"))
    backup_dir = staging_dir / ".oe_rollback_backup"
    preserve_backup = False
    try:
        generate_documents(staging_dir)
        generate_screenshots(staging_dir)
        generate_photos(staging_dir)
        generate_media(staging_dir)

        missing_staged = [rel for rel in new_rel_paths if not (staging_dir / rel).is_file()]
        if missing_staged:
            raise SystemExit(
                f"ERROR: Staged corpus is missing expected file(s): {', '.join(missing_staged)}"
            )

        out_dir.mkdir(parents=True, exist_ok=True)

        backed_up: list[str] = []
        backed_up_set: set[str] = set()
        newly_created: list[Path] = []
        had_manifest = os.path.lexists(manifest_path)
        manifest_backup = backup_dir / MANIFEST_NAME
        if had_manifest:
            manifest_backup.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(manifest_path, manifest_backup)
        manifest_attempted = False
        committed = False
        try:
            if clean and old_files:
                resolved_out = out_dir.resolve()
                for rel in old_files:
                    if rel in new_rel_set:
                        continue
                    raw_candidate = out_dir / rel
                    if not os.path.lexists(raw_candidate):
                        continue
                    st = os.lstat(raw_candidate)
                    if not stat.S_ISREG(st.st_mode):
                        continue
                    candidate = raw_candidate.resolve()
                    if resolved_out in candidate.parents:
                        if rel not in backed_up_set:
                            bkp = backup_dir / rel
                            bkp.parent.mkdir(parents=True, exist_ok=True)
                            shutil.copy2(raw_candidate, bkp)
                            backed_up.append(rel)
                            backed_up_set.add(rel)
                        raw_candidate.unlink()

            for rel in new_rel_paths:
                dest = out_dir / rel
                if os.path.lexists(dest):
                    if rel not in backed_up_set:
                        bkp = backup_dir / rel
                        bkp.parent.mkdir(parents=True, exist_ok=True)
                        shutil.copy2(dest, bkp)
                        backed_up.append(rel)
                        backed_up_set.add(rel)
                else:
                    newly_created.append(dest)
                _atomic_copy_file(staging_dir / rel, dest)

            manifest_payload = (
                json.dumps(
                    {
                        "schema_version": "1",
                        "generator": MANIFEST_GENERATOR,
                        "files": new_rel_paths,
                    },
                    indent=2,
                )
                + "\n"
            )
            manifest_attempted = True
            _atomic_write_text(manifest_path, manifest_payload)
            committed = True
        except BaseException:
            if not committed:
                restore_errors: list[str] = []
                for created in reversed(newly_created):
                    if os.path.lexists(created):
                        try:
                            created.unlink()
                        except OSError as exc:
                            restore_errors.append(f"unlink {created}: {exc}")
                for rel in reversed(backed_up):
                    bkp = backup_dir / rel
                    dest = out_dir / rel
                    if bkp.is_file():
                        try:
                            dest.parent.mkdir(parents=True, exist_ok=True)
                            try:
                                os.replace(bkp, dest)
                            except OSError:
                                shutil.copy2(bkp, dest)
                        except OSError as exc:
                            restore_errors.append(f"restore {dest}: {exc}")
                if manifest_attempted:
                    if had_manifest and manifest_backup.is_file():
                        try:
                            shutil.copy2(manifest_backup, manifest_path)
                        except OSError as exc:
                            restore_errors.append(f"restore {manifest_path}: {exc}")
                    elif not had_manifest and os.path.lexists(manifest_path):
                        try:
                            manifest_path.unlink()
                        except OSError as exc:
                            restore_errors.append(f"unlink {manifest_path}: {exc}")
                if restore_errors:
                    preserve_backup = True
                    sys.stderr.write(
                        f"ERROR: Corpus rollback failed to restore {len(restore_errors)} item(s); "
                        f"preserving rollback backup at {backup_dir}:\n"
                        + "\n".join(f"  - {err}" for err in restore_errors)
                        + "\n"
                    )
            raise
    finally:
        if preserve_backup:
            for entry in staging_dir.iterdir():
                if entry == backup_dir:
                    continue
                if entry.is_dir() and not entry.is_symlink():
                    shutil.rmtree(entry, ignore_errors=True)
                else:
                    try:
                        entry.unlink(missing_ok=True)
                    except OSError:
                        pass
        else:
            shutil.rmtree(staging_dir, ignore_errors=True)

    files = [out_dir / rel for rel in new_rel_paths]
    total_bytes = sum(p.stat().st_size for p in files if p.is_file())
    return len(files), total_bytes


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Build the deterministic synthetic Eval corpus for organize-everything."
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(__file__).resolve().parent / "corpus",
        help="Output directory for generated Eval corpus (default: evals/corpus)",
    )
    parser.add_argument(
        "--no-clean",
        action="store_true",
        help="Do not wipe the output directory before generating",
    )
    args = parser.parse_args(argv)

    count, total_bytes = build_corpus(args.out, clean=not args.no_clean)
    mb = total_bytes / (1024 * 1024)
    print(f"Built synthetic Eval corpus: {count} items, {total_bytes:,} bytes ({mb:.2f} MB) -> {args.out}")
    if total_bytes >= 5 * 1024 * 1024:
        raise SystemExit(f"ERROR: Eval corpus exceeded 5 MB budget ({mb:.2f} MB)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
