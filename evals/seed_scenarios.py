#!/usr/bin/env python3
"""Deterministic, non-private synthetic seed workspace generator for Everyindex.

Generates realistic multi-source example data and evaluation scenarios covering:
- Reading highlights: Kindle (`My Clippings.txt`) and Apple Books (`AEAnnotation` + `BKLibrary` SQLite)
- Saved bookmarks: Netscape HTML, Raindrop CSV, Pocket CSV, and Instapaper CSV
- Portable chat exports: WhatsApp, Telegram Desktop, Slack workspace, and Signal (JSON & JSONL)

Usage:
    python3 evals/seed_scenarios.py --out /tmp/everyindex-seed
"""

from __future__ import annotations

import argparse
import csv
import json
import sqlite3
from pathlib import Path

APPLE_EPOCH_OFFSET_SECS = 978_307_200


def core_data_ts(unix_secs: int) -> float:
    return float(unix_secs - APPLE_EPOCH_OFFSET_SECS)


def write_kindle_clippings(out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    clippings = [
        (
            "Designing Data-Intensive Applications (Martin Kleppmann)",
            "- Your Highlight on page 182 | Location 2784-2787 | Added on Tuesday, January 14, 2025 9:15:30 PM",
            "Write-ahead logs and LSM-trees turn random writes into sequential appends, making crash recovery deterministic and storage compaction predictable.",
        ),
        (
            "Designing Data-Intensive Applications (Martin Kleppmann)",
            "- Your Note on page 182 | Location 2787 | Added on Tuesday, January 14, 2025 9:17:00 PM",
            "Directly relevant to how our SQLite WAL snapshots avoid blocking live readers during incremental Sync.",
        ),
        # Exact duplicate clipping (Kindle frequently duplicates lines when re-highlighting).
        (
            "Designing Data-Intensive Applications (Martin Kleppmann)",
            "- Your Highlight on page 182 | Location 2784-2787 | Added on Tuesday, January 14, 2025 9:15:30 PM",
            "Write-ahead logs and LSM-trees turn random writes into sequential appends, making crash recovery deterministic and storage compaction predictable.",
        ),
        (
            "Designing Data-Intensive Applications (Martin Kleppmann)",
            "- Your Highlight on page 341 | Location 5220-5224 | Added on Friday, January 17, 2025 8:42:10 AM",
            "Linearizability is a recency guarantee on reads and writes of a single register; serializability guarantees that transactions execute as if in some serial order.",
        ),
        (
            "The Art of Doing Science and Engineering (Richard W. Hamming)",
            "- Your Highlight on page 294 | Location 4410-4414 | Added on Monday, February 3, 2025 7:30:00 PM",
            "It is better to solve the right problem the wrong way than to solve the wrong problem the right way; taste in problem selection compounds over decades.",
        ),
        (
            "Thinking, Fast and Slow (English Edition) (Daniel Kahneman)",
            "- Your Highlight on page 109 | Location 1672-1676 | Added on Wednesday, February 19, 2025 10:05:12 PM",
            "Base-rate neglect occurs when vivid anecdotal evidence crowds out the prior statistical probability of an outcome.",
        ),
        (
            "Thinking, Fast and Slow (English Edition) (Daniel Kahneman)",
            "- Your Bookmark on page 112 | Location 1710 | Added on Wednesday, February 19, 2025 10:08:00 PM",
            "",
        ),
        (
            "The Timeless Way of Building (Christopher Alexander)",
            "- Your Highlight on page 157 | Location 2401-2405 | Added on Sunday, March 9, 2025 4:20:00 PM",
            "A pattern language gives ordinary builders a shared vocabulary for recurring spatial forces without prescribing rigid templates.",
        ),
        (
            "Antifragile: Things That Gain from Disorder (Nassim Nicholas Taleb)",
            "- Your Highlight on page 214 | Location 3280-3284 | Added on Thursday, April 10, 2025 6:50:45 PM",
            "Optionality is the property of asymmetric upside with strictly bounded downside; tinkering beats top-down forecasting under uncertainty.",
        ),
    ]
    blocks = []
    for title, meta, body in clippings:
        if body:
            blocks.append(f"{title}\n{meta}\n\n{body}\n==========\n")
        else:
            blocks.append(f"{title}\n{meta}\n\n==========\n")
    (out_dir / "My Clippings.txt").write_text("\ufeff" + "".join(blocks), encoding="utf-8")


def write_apple_books(out_dir: Path) -> None:
    ae_dir = out_dir / "AEAnnotation"
    bk_dir = out_dir / "BKLibrary"
    ae_dir.mkdir(parents=True, exist_ok=True)
    bk_dir.mkdir(parents=True, exist_ok=True)

    bk_path = bk_dir / "BKLibrary_seed.sqlite"
    if bk_path.exists():
        bk_path.unlink()
    bk = sqlite3.connect(bk_path)
    bk.executescript(
        """
        CREATE TABLE ZBKLIBRARYASSET (
            Z_PK INTEGER PRIMARY KEY,
            ZASSETID TEXT,
            ZTITLE TEXT,
            ZAUTHOR TEXT,
            ZGENRE TEXT
        );
        """
    )
    bk.executemany(
        "INSERT INTO ZBKLIBRARYASSET VALUES (?, ?, ?, ?, ?)",
        [
            (1, "ASSET-DDIA", "A Philosophy of Software Design", "John Ousterhout", "Computer Science"),
            (2, "ASSET-CRAFT", "The Visual Display of Quantitative Information", "Edward R. Tufte", "Design"),
            (3, "ASSET-FIELD", "The Making of the Atomic Bomb", "Richard Rhodes", "History"),
        ],
    )
    bk.commit()
    bk.close()

    ae_path = ae_dir / "AEAnnotation_seed.sqlite"
    if ae_path.exists():
        ae_path.unlink()
    ae = sqlite3.connect(ae_path)
    ae.executescript(
        """
        CREATE TABLE ZAEANNOTATION (
            Z_PK INTEGER PRIMARY KEY,
            ZANNOTATIONUUID TEXT,
            ZANNOTATIONASSETID TEXT,
            ZANNOTATIONSELECTEDTEXT TEXT,
            ZANNOTATIONNOTE TEXT,
            ZFUTUREPROOFING5 TEXT,
            ZANNOTATIONLOCATION TEXT,
            ZANNOTATIONCREATIONDATE REAL,
            ZANNOTATIONMODIFICATIONDATE REAL,
            ZANNOTATIONDELETED INTEGER
        );
        """
    )
    ae.executemany(
        "INSERT INTO ZAEANNOTATION VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        [
            (
                1,
                "ann-001",
                "ASSET-DDIA",
                "The best modules are deep: they provide powerful functionality yet have simple interfaces.",
                "Core principle for Everyindex connector and interpreter seams.",
                "Chapter 4: Modules Should Be Deep",
                "epubcfi(/6/12!/4/2/8)",
                core_data_ts(1736900000),
                core_data_ts(1736900100),
                0,
            ),
            (
                2,
                "ann-002",
                "ASSET-DDIA",
                "Define errors out of existence whenever possible so callers handle fewer special cases.",
                None,
                "Chapter 10: Define Errors Out of Existence",
                "epubcfi(/6/24!/4/2/14)",
                core_data_ts(1737500000),
                core_data_ts(1737500000),
                0,
            ),
            (
                3,
                "ann-003",
                "ASSET-CRAFT",
                "Maximize the data-ink ratio within reason; erase non-data-ink and redundant chartjunk.",
                "Applies directly to compact Match cards and Raycast detail views.",
                "Chapter 4: Data-Ink and Graphical Redesign",
                "epubcfi(/6/10!/4/2/4)",
                core_data_ts(1739500000),
                core_data_ts(1739500200),
                0,
            ),
            (
                4,
                "ann-004",
                "ASSET-FIELD",
                "Leo Szilard conceived the nuclear chain reaction while waiting for a traffic light in Bloomsbury.",
                "Great example of cross-disciplinary synthesis.",
                "Chapter 1: Moonshine",
                "epubcfi(/6/4!/4/2/22)",
                core_data_ts(1741000000),
                core_data_ts(1741000000),
                0,
            ),
            (
                5,
                "ann-deleted",
                "ASSET-FIELD",
                "Deleted highlight sentinel that must never be indexed.",
                "Should be ignored",
                "Chapter 1",
                "epubcfi(/6/4!/4/2/99)",
                core_data_ts(1741000500),
                core_data_ts(1741000500),
                1,
            ),
        ],
    )
    ae.commit()
    ae.close()


def write_bookmark_exports(out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)

    # 1. Netscape Bookmark HTML (nested folders, tags, descriptions).
    netscape_html = """<!DOCTYPE NETSCAPE-Bookmark-file-1>
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 ADD_DATE="1735689600">Engineering</H3>
    <DL><p>
        <DT><H3 ADD_DATE="1735689600">Databases</H3>
        <DL><p>
            <DT><A HREF="https://www.sqlite.org/fts5.html" ADD_DATE="1736000000" TAGS="sqlite,search,bm25">SQLite FTS5 Full-Text Search Reference</A>
            <DD>Complete reference for FTS5 query syntax, BM25 ranking weights, and custom tokenizers.
            <DT><A HREF="https://github.com/asg017/sqlite-vec" ADD_DATE="1736500000" TAGS="sqlite,vectors,embeddings">sqlite-vec Vector Search Extension</A>
            <DD>Pure-C vector search extension for SQLite with float32 and quantized KNN queries.
        </DL><p>
    </DL><p>
    <DT><H3 ADD_DATE="1737000000">Design</H3>
    <DL><p>
        <DT><A HREF="https://practicaltypography.com/" ADD_DATE="1737100000" TAGS="typography,design">Butterick&apos;s Practical Typography</A>
        <DD>Clear rules for line length, hierarchy, and legible page rhythm.
    </DL><p>
</DL><p>
"""
    (out_dir / "netscape_bookmarks.html").write_text(netscape_html, encoding="utf-8")

    # 2. Raindrop.io CSV export.
    with (out_dir / "raindrop_export.csv").open("w", encoding="utf-8", newline="") as f:
        w = csv.writer(f)
        w.writerow(["id", "title", "note", "excerpt", "url", "folder", "tags", "created", "cover", "highlights", "favorite"])
        w.writerow([
            "101",
            "Reciprocal Rank Fusion Outperforms Condorcet and Individual Rank Learning Methods",
            "Key baseline formula k=60 for fusing lexical BM25 with dense vector recall.",
            "RRF combines ranked lists using 1 / (k + rank) without requiring score normalization.",
            "https://plg.uwaterloo.ca/~gvcormac/cormacksigir09-rrf.pdf",
            "Research/Information Retrieval",
            "rrf, ranking, hybrid-search",
            "2025-01-22T15:30:00Z",
            "",
            "Simple reciprocal rank fusion consistently beats single-signal retrieval across TREC collections.",
            "true",
        ])
        w.writerow([
            "102",
            "Local-First Software: You Own Your Data, in spite of the Cloud",
            "North-star architecture essay on offline ownership and zero lock-in.",
            "Seven ideals of local-first software including fast response, offline work, and long-term preservation.",
            "https://www.inkandswitch.com/local-first/",
            "Research/Architecture",
            "local-first, privacy, sync",
            "2025-02-08T11:00:00Z",
            "",
            "",
            "true",
        ])

    # 3. Pocket CSV export.
    with (out_dir / "pocket_export.csv").open("w", encoding="utf-8", newline="") as f:
        w = csv.writer(f)
        w.writerow(["title", "url", "time_added", "cursor", "tags", "status"])
        w.writerow([
            "Whisper.cpp High-Performance Local Speech Inference",
            "https://github.com/ggml-org/whisper.cpp",
            "1740100000",
            "1",
            "audio|transcription|cpp",
            "archive",
        ])
        w.writerow([
            "Rust Performance Book: Hashing and Allocation Tuning",
            "https://nnethercote.github.io/perf-book/",
            "1740900000",
            "2",
            "rust|performance",
            "unread",
        ])

    # 4. Instapaper CSV export.
    with (out_dir / "instapaper_export.csv").open("w", encoding="utf-8", newline="") as f:
        w = csv.writer(f)
        w.writerow(["URL", "Title", "Selection", "Folder", "Timestamp"])
        w.writerow([
            "https://matklad.github.io/2021/02/06/ARCHITECTURE.md.html",
            "ARCHITECTURE.md Guide for Navigating Codebases",
            "Keep architecture maps short, describe invariants and boundaries, and avoid file-by-file sprawl.",
            "Engineering",
            "1741500000",
        ])


def write_chat_exports(out_dir: Path) -> None:
    # WhatsApp
    wa_dir = out_dir / "whatsapp-field-ops"
    wa_dir.mkdir(parents=True, exist_ok=True)
    (wa_dir / "_chat.txt").write_text(
        "\ufeff[14/02/2025, 9:15:00 AM] Sarah Chen: Comparing RRF k=60 vs k=30 on our local search benchmark today.\n"
        "[14/02/2025, 9:18:10 AM] Alex Rivera: Nice — also check whether Apple Books highlights show up cleanly in Raycast Peek.\n",
        encoding="utf-8",
    )

    # Telegram
    tg_dir = out_dir / "telegram-desktop"
    tg_dir.mkdir(parents=True, exist_ok=True)
    (tg_dir / "result.json").write_text(
        json.dumps(
            {
                "personal_information": {"user_id": 42, "first_name": "Austin", "last_name": "Kelsay"},
                "chats": {
                    "list": [
                        {
                            "name": "Local AI Hardware",
                            "type": "private_supergroup",
                            "id": 7001,
                            "messages": [
                                {
                                    "id": 1,
                                    "type": "message",
                                    "date": "2025-03-01T16:20:00",
                                    "date_unixtime": "1740846000",
                                    "from": "Austin Kelsay",
                                    "from_id": "user42",
                                    "text": "Benchmarked llama.cpp embeddings and whisper-server over loopback HTTP on Linux.",
                                }
                            ],
                        }
                    ]
                },
            },
            indent=2,
        ),
        encoding="utf-8",
    )

    # Slack
    sl_dir = out_dir / "slack-workspace"
    (sl_dir / "search-quality").mkdir(parents=True, exist_ok=True)
    (sl_dir / "users.json").write_text(
        json.dumps(
            [
                {
                    "id": "U01MAYA",
                    "name": "mlin",
                    "real_name": "Maya Lin",
                    "profile": {"display_name": "Maya", "email": "maya@example.test"},
                }
            ],
            indent=2,
        ),
        encoding="utf-8",
    )
    (sl_dir / "channels.json").write_text(
        json.dumps([{"id": "C01SQ", "name": "search-quality", "members": ["U01MAYA"]}], indent=2),
        encoding="utf-8",
    )
    (sl_dir / "search-quality" / "2025-03-18.json").write_text(
        json.dumps(
            [
                {
                    "type": "message",
                    "user": "U01MAYA",
                    "text": "Uploaded the updated <https://example.test/hillclimb|Hill climb rubric> for <#C01SQ|>",
                    "ts": "1742300000.000100",
                }
            ],
            indent=2,
        ),
        encoding="utf-8",
    )

    # Signal
    sig_dir = out_dir / "signal-exports"
    sig_dir.mkdir(parents=True, exist_ok=True)
    (sig_dir / "signal_export.json").write_text(
        json.dumps(
            {
                "conversations": [
                    {
                        "id": "conv-reading",
                        "name": "Reading Circle",
                        "members": ["Elena Rostova"],
                        "messages": [
                            {
                                "timestamp": 1743000000000,
                                "sender": "Elena Rostova",
                                "sender_phone": "+15553334444",
                                "type": "incoming",
                                "body": "Did you save that Tufte data-ink ratio highlight from Chapter 4?",
                            }
                        ],
                    }
                ]
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    (sig_dir / "signal_messages.jsonl").write_text(
        json.dumps(
            {
                "conversation": "Field Research Notes",
                "sender": "Devon Park",
                "timestamp": 1743200000000,
                "type": "incoming",
                "body": "Confirmed deterministic SQLite snapshot hashing across Linux and macOS runs.",
            }
        )
        + "\n",
        encoding="utf-8",
    )


def write_scenarios_manifest(out_dir: Path) -> None:
    scenarios = {
        "schema": "everyindex-seed-scenarios-v1",
        "sources": [
            {"name": "kindle", "kind": "kindle", "path": "reading/kindle"},
            {"name": "apple-books", "kind": "apple-books", "path": "reading/apple-books"},
            {"name": "bookmarks", "kind": "bookmarks", "path": "bookmarks"},
            {"name": "chats", "kind": "chat", "path": "chats"},
        ],
        "queries": [
            {"query": "LSM-trees sequential appends crash recovery", "expect_source": "kindle", "expect_substring": "Kleppmann"},
            {"query": "base-rate neglect anecdotal evidence", "expect_source": "kindle", "expect_substring": "Kahneman"},
            {"query": "deep modules simple interfaces", "expect_source": "apple-books", "expect_substring": "Ousterhout"},
            {"query": "data-ink ratio chartjunk", "expect_source": "apple-books", "expect_substring": "Tufte"},
            {"query": "FTS5 BM25 custom tokenizers", "expect_source": "bookmarks", "expect_substring": "sqlite.org/fts5.html"},
            {"query": "reciprocal rank fusion k=60", "expect_source": "bookmarks", "expect_substring": "cormacksigir09-rrf.pdf"},
            {"query": "local-first software seven ideals", "expect_source": "bookmarks", "expect_substring": "inkandswitch.com/local-first"},
            {"query": "whisper.cpp speech inference", "expect_source": "bookmarks", "expect_substring": "whisper.cpp"},
            {"query": "ARCHITECTURE.md invariants boundaries", "expect_source": "bookmarks", "expect_substring": "ARCHITECTURE.md"},
            {"query": "RRF k=60 vs k=30 local search benchmark", "expect_source": "chats", "expect_substring": "Sarah Chen"},
            {"query": "llama.cpp loopback HTTP Linux", "expect_source": "chats", "expect_substring": "Local AI Hardware"},
            {"query": "Hill climb rubric", "expect_source": "chats", "expect_substring": "search-quality"},
            {"query": "Tufte data-ink ratio highlight Chapter 4", "expect_source": "chats", "expect_substring": "Elena Rostova"},
            {"query": "deterministic SQLite snapshot hashing", "expect_source": "chats", "expect_substring": "Devon Park"},
        ],
    }
    (out_dir / "scenarios.json").write_text(json.dumps(scenarios, indent=2) + "\n", encoding="utf-8")


def build_seed(out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    write_kindle_clippings(out_dir / "reading" / "kindle")
    write_apple_books(out_dir / "reading" / "apple-books")
    write_bookmark_exports(out_dir / "bookmarks")
    write_chat_exports(out_dir / "chats")
    write_scenarios_manifest(out_dir)


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate synthetic Everyindex seed workspace.")
    parser.add_argument("--out", type=Path, required=True, help="Output directory for synthetic seed data")
    args = parser.parse_args()
    build_seed(args.out)
    print(f"Generated Everyindex seed workspace at {args.out}")


if __name__ == "__main__":
    main()
