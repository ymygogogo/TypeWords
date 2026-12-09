"""Build the self-hosted community dictionaries from a pinned GPL-3.0 source."""

import json
import re
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.request import urlopen

REVISION = "06dcad0c3dfc25e709dfe0413483c03d4277f8da"
SOURCE = f"https://raw.githubusercontent.com/RealKai42/qwerty-learner/{REVISION}/public/dicts"
PUBLIC = Path(__file__).resolve().parents[1] / "public"
BOOKS = [
    (20001, "CET-6", "CET6_T.json", "中国考试", "大学英语", True),
    (20002, "考研", "KaoYan_3_T.json", "中国考试", "考研", True),
    (20003, "专四", "Level4luan_2_T.json", "中国考试", "大学英语", False),
    (20004, "专八", "Level8luan_2_T.json", "中国考试", "大学英语", False),
    (20005, "PETS", "PETS_3.json", "中国考试", "PETS", False),
    (20006, "IELTS", "IELTS_3_T.json", "国际考试", "雅思", True),
    (20007, "TOEFL", "TOEFL_3_T.json", "国际考试", "托福", True),
    (20008, "GRE", "GRE_3_T.json", "国际考试", "GRE", False),
    (20009, "GMAT", "GMAT_3_T.json", "国际考试", "GMAT", False),
    (20010, "SAT", "SAT_3_T.json", "国际考试", "SAT", False),
    (20011, "商务英语", "BEC_2_T.json", "国际考试", "BEC", False),
    (20012, "BEC", "BEC_3_T.json", "国际考试", "BEC", False),
    (20013, "高考 3500 词", "GaoKao_3500.json", "青少年英语", "通用", True),
    (20014, "中考核心词", "ZhongKaoHeXin.json", "青少年英语", "通用", False),
    (20015, "Coder Dict", "it-words.json", "代码练习", "通用", True),
    (20016, "计算机专用英语", "itVocabulary.json", "代码练习", "通用", False),
    (20017, "Top 2000 words", "top2000words.json", "通用英语", "常用词", False),
    (20018, "PTE 基础词汇", "PTE_junior.json", "国际考试", "PTE", False),
    (20019, "KET", "ket2021.json", "国际考试", "剑桥英语", False),
]


def download(book):
    book_id, name, source_file, category, tag, recommended = book
    if len(sys.argv) == 2:
        records = json.loads((Path(sys.argv[1]) / source_file).read_text(encoding="utf-8"))
    else:
        with urlopen(f"{SOURCE}/{source_file}", timeout=30) as response:
            records = json.load(response)
    words = {}
    for row in records:
        word = row["name"].strip()
        if not word:
            continue
        key = word.casefold()
        if key not in words:
            words[key] = {
                "id": f"qwl-{book_id}-{len(words) + 1}",
                "word": word,
                "phonetic0": (row.get("ukphone") or "").strip(),
                "phonetic1": (row.get("usphone") or "").strip(),
                "trans": [],
                "sentences": [],
                "phrases": [],
                "synos": [],
                "relWords": {"root": "", "rels": []},
                "etymology": [],
            }
        meanings = words[key]["trans"]
        for text in row.get("trans", []):
            text = text.strip()
            if not text:
                continue
            match = re.fullmatch(r"([A-Za-z][A-Za-z/]*\.)\s*(.+)", text)
            pos, meaning = match.groups() if match else ("", text)
            entry = {"pos": pos, "cn": meaning}
            if entry not in meanings:
                meanings.append(entry)
    if not words:
        raise ValueError(f"Empty source dictionary: {source_file}")
    return {
        "id": book_id,
        "enName": Path(source_file).stem,
        "name": name,
        "description": f"{name}词库 · Qwerty Learner 社区版",
        "category": category,
        "tags": [tag],
        "url": f"qwerty-{source_file}",
        "length": len(words),
        "language": "en",
        "translateLanguage": "zh_CN",
        "version": 1,
        "type": "word",
        "recommended": recommended,
    }, list(words.values())


def write_json(path, rows):
    lines = [json.dumps(row, ensure_ascii=False, separators=(",", ":")) for row in rows]
    path.write_text("[\n" + ",\n".join(lines) + "\n]\n", encoding="utf-8")


def main():
    with ThreadPoolExecutor(max_workers=6) as pool:
        imported = list(pool.map(download, BOOKS))
    for index_name, recommendations_only in (("word.json", False), ("recommend_word.json", True)):
        path = PUBLIC / "list" / index_name
        current = json.loads(path.read_text(encoding="utf-8"))
        other_books = [book for book in current if not book["url"].startswith("qwerty-")]
        write_json(path, other_books + [
            book for book, _ in imported if book["recommended"] or not recommendations_only
        ])
    for book, words in imported:
        write_json(PUBLIC / "dicts" / "en" / "word" / book["url"], words)
        print(f'{book["name"]}\t{len(words)}')


if __name__ == "__main__":
    main()
