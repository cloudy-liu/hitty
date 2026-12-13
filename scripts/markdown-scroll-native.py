"""Measure production Markdown scroll frames with isolated native app data."""

import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--phase", required=True)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--case", choices=("medium-prose", "medium-diagrams", "large-navigation", "long-outline"))
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    large = (ROOT / "tests/fixtures/markdown/large-navigation.md").read_text(encoding="utf-8")
    paragraph = "A paragraph of ordinary Markdown reading text, with enough words to wrap naturally.\n\n"
    prose = "# Scroll performance\n\n"
    for section in range(1, 49):
        prose += f"## Section {section:02}\n\n" + paragraph * 6
    diagrams = large.split("## Long sequence")[0] + "\n## Reading body\n\n"
    diagrams += paragraph * ((28000 - len(diagrams.encode())) // len(paragraph.encode()))
    long_outline = "# Long reading document\n\n"
    for section in range(1, 721):
        long_outline += f"## Section {section:03}\n\n" + paragraph * 6
    cases = {"medium-prose": prose, "medium-diagrams": diagrams, "large-navigation": large,
             "long-outline": long_outline}
    results = []
    for case, source in cases.items():
        if args.case and case != args.case:
            continue
        for outline in (False, True):
            runs = []
            for repeat in range(args.repeats):
                label = f"{args.phase}-{case}-{'outline' if outline else 'closed'}-{repeat + 1}"
                fixture = Path(tempfile.mkdtemp(prefix="hitty-scroll-profile-"))
                project = fixture / "project"
                project.mkdir()
                (project / "README.md").write_text(source, encoding="utf-8", newline="\n")
                profile_path = output / f"{label}.json"
                options = dict(root=str(project), files=["README.md"], preview=True,
                               width=1380, height=850, dark=False, sidebar_width=210,
                               right_panel=outline, panel_width=310,
                               output=str(fixture / "ready.json"),
                               markdown_profile=str(profile_path), hold_seconds=1)
                if outline:
                    options["panel_mode"] = "outline"
                (fixture / "options.json").write_text(json.dumps(options), encoding="utf-8")
                with (output / f"{label}.log").open("w", encoding="utf-8") as log:
                    completed = subprocess.run([
                        str(binary), "--config-dir", str(fixture / "config"),
                        "--document-visual", str(fixture / "options.json"),
                    ], stdout=log, stderr=log, timeout=120,
                        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
                assert completed.returncode == 0, (label, completed.returncode)
                profile = json.loads(profile_path.read_text(encoding="utf-8"))
                assert profile["min_scroll_offset"] < -500
                if outline:
                    assert profile["outline_headings"] > 0, "Outline must be populated while measuring"
                if "diagram_rasters" in profile and case in ("medium-diagrams", "large-navigation"):
                    assert profile["diagram_rasters"] > 0, "The scroll must visit a rendered diagram"
                frames = profile["frames"]
                down, up = frames[:55], frames[55:]
                assert down[-1]["offset"] < down[0]["offset"]
                assert up[-1]["offset"] > up[0]["offset"]
                profile["down_ms"] = statistics.median(frame["cpu_ms"] for frame in down)
                profile["up_ms"] = statistics.median(frame["cpu_ms"] for frame in up)
                profile["peak_ms"] = max(frame["cpu_ms"] for frame in frames)
                profile.update(source_sha256=hashlib.sha256(source.encode()).hexdigest(),
                               binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                               case=case, phase=args.phase)
                profile_path.write_text(json.dumps(profile, indent=2) + "\n", encoding="utf-8", newline="\n")
                runs.append(profile)
            result = dict(case=case, outline=outline, source_bytes=runs[0]["source_bytes"],
                          virtualized=runs[0].get("virtualized"),
                          median_ms=statistics.median(run["median_ms"] for run in runs),
                          p95_ms=statistics.median(run["p95_ms"] for run in runs),
                          worst_frame_ms=max(run["max_ms"] for run in runs),
                          repeats=len(runs))
            for metric in ("first_draw_ms", "down_ms", "up_ms", "peak_ms", "post_scroll_raster_wait_ms"):
                if all(run.get(metric) is not None for run in runs):
                    result[metric] = statistics.median(run[metric] for run in runs)
            results.append(result)
            print(json.dumps(result), flush=True)
    (output / f"{args.phase}-summary.json").write_text(
        json.dumps(results, indent=2) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
