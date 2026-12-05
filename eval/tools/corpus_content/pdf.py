"""Original PDF documents for the evaluation corpus.

Born-digital documents carry a real text stream in a predefined CJK CMap font.
Scanned and mixed samples carry a deterministic raster page instead of a text
layer; legible paper scans and two-column typesetting are declared as gaps where
the fixture cannot honestly provide them.
"""


def _rects(layout, count):
    """Deterministic block geometry in PDF points on 595x842 pages."""
    rects = []
    if layout == "single":
        for i in range(count):
            rects.append((72, 90 + i * 66, 451, 56))
    elif layout == "two_column":
        per_col = (count + 1) // 2
        for i in range(count):
            col = i // per_col
            row = i % per_col
            rects.append((60 + col * 250, 90 + row * 66, 225, 56))
    elif layout == "table":
        cols = 3
        for i in range(count):
            rects.append((70 + (i % cols) * 160, 120 + (i // cols) * 70, 150, 58))
    elif layout == "footnote":
        for i in range(count - 2):
            rects.append((72, 90 + i * 66, 451, 56))
        rects.append((72, 700, 451, 40))
        rects.append((72, 750, 451, 40))
    else:
        raise AssertionError(layout)
    return rects


def _pdf(num, lang, difficulty, tags, kind, blocks, *, layout="single", pages=1,
         names=(), page_size=(595, 842), direction="horizontal"):
    sid = f"pdf-{num:02d}"
    rects = _rects(layout, len(blocks))
    font_pt = 10
    min_font_px = round(font_pt * 216 / 72)
    built = []
    for i, (source, target) in enumerate(blocks):
        page = 0 if kind != "mixed_text_scan" or i < 6 else 1
        x, y, w, h = rects[i]
        px = [x * 3, y * 3, (x + w) * 3, y * 3, (x + w) * 3, (y + h) * 3, x * 3, (y + h) * 3]
        placement = [(x - 2) * 3, (y - 2) * 3, (x + w + 2) * 3, (y - 2) * 3,
                     (x + w + 2) * 3, (y + h + 2) * 3, (x - 2) * 3, (y + h + 2) * 3]
        built.append({
            "id": f"{sid}-b{i + 1:02d}",
            "page": page,
            "order": i,
            "rect_pt": [x, y, w, h],
            "px": px,
            "placement": placement,
            "direction": direction,
            "min_font_px": min_font_px,
            "source": source,
            "targets": [target],
            "font_pt": font_pt,
        })
    gaps = [f"NOT VERIFIED: human review not available for {sid}"]
    if kind in ("scanned", "mixed_text_scan"):
        gaps.append(f"NOT VERIFIED: legible scanned paper not available for {sid} "
                    "(deterministic raster page, text layer absent)")
    return {
        "feature": "pdf",
        "id": sid,
        "lang": lang,
        "difficulty": difficulty,
        "tags": tags,
        "kind": kind,
        "pages": pages,
        "page_size_pt": list(page_size),
        "blocks": built,
        "glossary": [
            {
                "term_id": f"pn.{src}",
                "source": src,
                "preferred_target": target,
                "allowed_targets": [target] + list(allowed),
                "notes": note,
            }
            for src, target, allowed, note in names
        ],
        "routes": ["render", "extract" if kind == "born_digital" else "ocr",
                   "translate", "typeset", "export"],
        "gaps": gaps,
    }


LONG_JA = ("本調査では、港の北側に位置する旧倉庫群の構造と利用の変遷を記録し、"
           "保存の可否を判断するための基礎資料を作成することを目的としている。")
LONG_EN = ("The committee reviewed the survey data for the north harbour warehouses, "
           "compared the original drawings with the current condition of each building, "
           "and agreed that a second inspection should take place after the winter storms "
           "before any decision on demolition is recorded in the public register.")

SAMPLES = [
    _pdf(1, "ja", "easy", ["born_digital", "vertical"], "born_digital", [
        (LONG_JA, "本调查旨在记录位于港口北侧的旧仓库群的结构与使用变迁，"
                  "并制作判断是否保存的基础资料。"),
        ("調査の対象は、石造りの倉庫三棟と、木造の事務所一棟である。",
         "调查对象为三栋石造仓库和一栋木造事务所。"),
        ("各建物について、外壁、屋根、開口部の状態を記録した。",
         "对每栋建筑记录了外墙、屋顶和开口部的状态。"),
        ("石造倉庫のうち二棟は、現在も荷の保管に使われている。",
         "两栋石造仓库目前仍用于存放货物。"),
        ("木造事務所は使用されておらず、床の一部が傷んでいる。",
         "木造事务所已不再使用，部分地板受损。"),
        ("調査は平日の午前中に行い、作業中の倉庫には立ち入らなかった。",
         "调查在工作日上午进行，未进入作业中的仓库。"),
        ("写真は建物ごとに整理し、番号を付けて保存した。",
         "照片按建筑整理，编号保存。"),
        ("次回は冬の後に再調査を行い、傷みの進行を比較する。",
         "下次将在冬季之后再次调查，比较损坏的进展。"),
        ("結果は報告書にまとめ、保存の判断材料とする。",
         "结果将整理成报告书，作为保存判断的材料。"),
        ("報告書の公開は、所有者との協議の後に行う。",
         "报告书的公开将在与所有者协商后进行。"),
    ], direction="vertical"),
    _pdf(2, "ja", "easy", ["born_digital", "vertical"], "born_digital", [
        ("令和八年の利用者数は、前年より十二パーセント増加した。",
         "令和八年的使用人数比前一年增加了百分之十二。"),
        ("一日平均の利用者は六百四十人で、週末は九百人を超える。",
         "日均使用人数为六百四十人，周末超过九百人。"),
        ("貸出冊数は一か月あたり一万二千冊だった。",
         "每月借出册数为一万二千册。"),
        ("返却の遅れは全体の三パーセント未満である。",
         "逾期归还不到整体的百分之三。"),
        ("蔵書数は八万冊で、そのうち二割が新刊である。",
         "藏书八万册，其中两成是新书。"),
        ("閲覧席は八十席あり、午後は七割が埋まる。",
         "阅览座位有八十个，下午七成坐满。"),
        ("複写機は三台設置し、一台は故障中である。",
         "设置了台复印机，其中一台故障中。"),
        ("職員は常勤が九人、非常勤が十四人である。",
         "职员全职九人，兼职十四人。"),
        ("来年度は開館時間の延長を予定している。",
         "下一年度计划延长开馆时间。"),
        ("詳細は三月の広報でお知らせする。",
         "详情将在三月的公报中通知。"),
    ], direction="vertical"),
    _pdf(3, "ja", "medium", ["scanned", "high_name_density"], "scanned", [
        ("サトウは、港の倉庫の鍵を管理している。",
         "佐藤管理着港口仓库的钥匙。"),
        ("タナカは、倉庫の修繕の見積もりを作成した。",
         "田仲制作了仓库修缮的估价单。"),
        ("サトウとタナカは、修繕の順番について話し合った。",
         "佐藤和田仲就修缮顺序进行了讨论。"),
        ("タナカは、屋根を先に直すべきだと主張した。",
         "田仲主张应该先修屋顶。"),
        ("サトウは、ヤマダの意見を聞いて床の傷みを優先すべきだと答えた。",
         "佐藤听取山田的意见，回答说应优先处理地板损坏。"),
        ("二人は、まず床を調べることで一致した。",
         "两人一致同意先调查地板。"),
        ("サトウは、調査の日程を手帳に書き込んだ。",
         "佐藤把调查日程写进了记事本。"),
        ("タナカは、必要な材料の数を数えた。",
         "田仲清点了所需材料的数量。"),
        ("ヤマダは、作業中の安全を確認するよう求めた。",
         "山田要求确认作业中的安全。"),
        ("タナカは、翌週に下見を行うと答えた。",
         "田仲回答说下周进行实地查看。"),
        ("メモはサトウが保管し、タナカに写しを渡した。",
         "笔记由佐藤保管，并给了田仲一份副本。"),
    ], names=[
        ("サトウ", "佐藤", [], "担当者名，统一译作佐藤"),
        ("タナカ", "田仲", [], "担当者名，统一译作田仲"),
        ("ヤマダ", "山田", [], "担当者名，统一译作山田"),
    ]),
    _pdf(4, "ja", "medium", ["scanned", "long_sentence"], "scanned", [
        ("避難訓練は、毎年六月の第一週に全社員が参加して行われ、各部署の責任者は前日までに経路と非常口を確認し、訓練の結果を一か月後に掲示板で公開することになっている。",
         "避难训练在每年六月第一周全员参加进行，各部门负责人须在前一天确认路线和紧急出口，训练结果在一个月后公布在公告栏。"),
        ("訓練の前日には、各部署の責任者が経路を確認し、非常口の前に物がないことを確かめる。",
         "训练前一天，各部门负责人确认路线，确保紧急出口前没有堆放物品。"),
        ("当日は、放送の合図で一斉に階段を使い、一階の駐車場に集合する。",
         "当天按广播信号统一走楼梯，在一楼停车场集合。"),
        ("エレベーターは使用しない。",
         "不使用电梯。"),
        ("各部署は人数を数え、本部に報告する。",
         "各部门清点人数，向本部报告。"),
        ("負傷者を想定した班は、担架の運び方を練習する。",
         "负责伤员情景的班组练习担架搬运方法。"),
        ("訓練の後には、気づいた点を短い用紙に書いて提出する。",
         "训练后把注意到的点写在简短表格上提交。"),
        ("昨年は、階段の途中で立ち止まる人が多かったという指摘があった。",
         "去年有意见指出，很多人在楼梯中途停下。"),
        ("今年は、前の人との間を空けすぎないよう注意する。",
         "今年注意不要与前一个人拉开太大距离。"),
        ("結果は一か月後に掲示板で公開する。",
         "结果将在一个月后公布在公告栏。"),
    ]),
    _pdf(5, "ja", "medium", ["mixed_text_scan", "two_column"], "mixed_text_scan", [
        ("第一節では、調査の目的と範囲を述べる。",
         "第一节说明调查的目的和范围。"),
        ("第二節では、建物の現状を写真と図で示す。",
         "第二节用照片和图示说明建筑的现状。"),
        ("第三節では、修繕の優先順位を整理する。",
         "第三节整理修缮的优先顺序。"),
        ("第四節では、費用の概算と工期を示す。",
         "第四节给出费用的概算和工期。"),
        ("第五節では、保存か解体かの判断基準を述べる。",
         "第五节说明保存或拆除的判断标准。"),
        ("第六節では、今後の調査予定をまとめる。",
         "第六节汇总今后的调查计划。"),
        ("付録には、現地で撮影した写真を収める。",
         "附录收录现场拍摄的照片。"),
        ("付録の写真には、撮影日と場所を記録した。",
         "附录照片记录了拍摄日期和地点。"),
        ("本文の数値は、現地調査の記録に基づく。",
         "正文中的数值基于现场调查记录。"),
        ("引用した資料は、参考文献に一覧で示す。",
         "引用的资料在参考文献中列出。"),
    ], layout="two_column", pages=2),
    _pdf(6, "ja", "medium", ["mixed_text_scan", "table"], "mixed_text_scan", [
        ("品名", "品名"),
        ("数量", "数量"),
        ("保管場所", "保管场所"),
        ("木材", "木材"),
        ("十二束", "十二捆"),
        ("北倉庫", "北仓库"),
        ("鉄板", "铁板"),
        ("八枚", "八张"),
        ("東倉庫", "东仓库"),
        ("涂料", "涂料"),
        ("二十缶", "二十罐"),
        ("南倉庫", "南仓库"),
    ], layout="table", pages=2),
    _pdf(7, "en", "medium", ["born_digital", "high_name_density", "two_column"], "born_digital", [
        ("Ishikawa keeps copies of the original drawings for the north warehouse.",
         "石川保管着北仓库原始图纸的副本。"),
        ("Mori carried out the site survey and measured the main hall.",
         "森进行了现场测量，测量了主厅。"),
        ("Ishikawa and Mori compared the drawings with the current condition.",
         "石川和森比较了图纸与现状。"),
        ("Mori pointed out that the column positions differ from the drawings.",
         "森指出柱子的位置与图纸不同。"),
        ("Ishikawa said they would look for records of the later extension.",
         "石川表示要查找后来扩建的记录。"),
        ("Mori proposed inspecting the space under the floor.",
         "森提议检查地板下方的空间。"),
        ("Ishikawa said Ota's consent was needed before the inspection.",
         "石川说检查前需要取得太田的同意。"),
        ("Mori prepared a consent letter for Ota and attached the survey notes.",
         "森为太田准备了同意书，并附上调查笔记。"),
        ("Ishikawa sent the letter to Ota and kept a copy in the file.",
         "石川把信寄给太田，并在档案中留了副本。"),
        ("Mori said they would set the inspection date after the reply arrived.",
         "森说等回复到达后再决定检查日期。"),
    ], layout="two_column", names=[
        ("Ishikawa", "石川", [], "architect name"),
        ("Mori", "森", [], "surveyor name"),
        ("Ota", "太田", [], "owner name"),
    ]),
    _pdf(8, "en", "hard", ["born_digital", "high_name_density", "long_sentence",
                            "number_unit", "footnote_formula"], "born_digital", [
        (LONG_EN, "委员会审查了北港仓库的调查数据，将原始图纸与每栋建筑的现状进行了比较，"
                  "并同意在冬季风暴之后进行第二次检查，然后再把拆除决定记入公共登记册。"),
        ("Helen recorded 42 structural defects, and Omar classified 17 of them as urgent.",
         "海伦记录了四十二处结构缺陷，奥马尔将其中的十七处列为紧急。"),
        ("Helen and Omar disagreed about the eastern wall, but both agreed to inspect it again.",
         "海伦和奥马尔对东墙意见不同，但都同意再次检查。"),
        ("Omar noted that Dana had found the roof drains blocked in three places.",
         "奥马尔指出达娜发现屋顶排水口有三处堵塞。"),
        ("Helen added that the northern door no longer closes properly.",
         "海伦补充说北侧的门已经无法正常关闭。"),
        ("The estimate for the first phase is 28 working days.",
         "第一阶段的预计工期为二十八个工作日。"),
        ("Dana asked Omar to prepare the cost table before the next meeting.",
         "达娜要求奥马尔在下次会议前准备费用表。"),
        ("Helen will photograph the eastern wall from the same position each week.",
         "海伦每周将从同一位置拍摄东墙。"),
        ("Footnote 1: measurements exclude the temporary scaffold.",
         "脚注一：测量不包括临时脚手架。"),
        ("Formula: total cost = labour + materials + inspection fees.",
         "公式：总费用＝人工＋材料＋检查费。"),
    ], layout="footnote", names=[
        ("Helen", "海伦", [], "inspector name"),
        ("Omar", "奥马尔", [], "engineer name"),
        ("Dana", "达娜", [], "committee name"),
    ]),
    _pdf(9, "en", "hard",
         ["scanned", "high_name_density", "number_unit", "table", "long_sentence"],
         "scanned", [
        ("Kara, Jonas and Marta spent the whole morning in the two harbour warehouses "
         "counting every pallet and checking the totals against the delivery sheets, "
         "because the quarterly stocktake had to be finished before the ferry left at noon "
         "and any difference between the physical count and the ledger would have delayed "
         "the loading schedule by at least one day.",
         "卡拉、乔纳斯和玛尔塔花了整个上午在两个港口仓库清点每一个托盘，并把总数与送货单核对，"
         "因为季度盘点必须在中午渡轮离港前完成，实物清点与账本之间的任何差异都会使装船计划至少延误一天。"),
        ("Jonas counted 24 pallets in the east warehouse.", "乔纳斯在东仓库清点了二十四托盘。"),
        ("Kara and Jonas compared the two counts.", "卡拉和乔纳斯比较了两次清点。"),
        ("Jonas and Marta found that 5 pallets were recorded twice.", "乔纳斯和玛尔塔发现有五托盘被重复记录。"),
        ("Kara corrected the table and noted the change.", "卡拉修正了表格并记录变更。"),
        ("Jonas photographed the corrected rows.", "乔纳斯拍摄了修正后的行。"),
        ("Kara asked for a third count before closing.", "卡拉要求在关闭前进行第三次清点。"),
        ("Jonas agreed and started at 4 o'clock.", "乔纳斯同意，四点开始。"),
        ("Kara recorded the final total as 55 pallets.", "卡拉记录最终合计为五十五托盘。"),
        ("Jonas signed the sheet, Marta copied it, and Kara filed it.",
         "乔纳斯签了表，玛尔塔复印，卡拉归档。"),
        ("The table below matches the signed sheet.", "下表与签署的表一致。"),
        ("A copy was sent to the warehouse office.", "副本已送交仓库办公室。"),
    ], layout="table", names=[
        ("Kara", "卡拉", [], "counter name"),
        ("Jonas", "乔纳斯", [], "counter name"),
        ("Marta", "玛尔塔", [], "clerk name"),
    ]),
    _pdf(10, "en", "hard",
         ["scanned", "long_sentence", "footnote_formula", "number_unit"], "scanned", [
        ("The inspection team returned to the pier at low tide, when the damaged piles are "
         "visible above the water line and the silt under the deck can be measured without "
         "disturbing the fishing boats that moor there overnight.",
         "检查组在退潮时回到码头，那时受损的桩基露出水面，可以在不打扰夜间停泊的渔船的情况下"
         "测量甲板下的淤泥。"),
        ("Two of the twelve piles are split near the northern end, and the damaged section "
         "runs for about three metres.",
         "十二根桩中有两根在北端附近开裂，损坏段长约三米。"),
        ("The deck boards above them move when walked on.", "上面的甲板板踩上去会移动。"),
        ("The team marked the area with rope.", "团队用绳子标出了区域。"),
        ("No one was allowed onto the marked section.", "禁止任何人进入标记区域。"),
        ("The fishing cooperative was informed the same day.", "当天通知了渔业合作社。"),
        ("A temporary support will be installed next week.", "下周将安装临时支撑。"),
        ("The final repair plan depends on the winter inspection.", "最终修复方案取决于冬季检查。"),
        ("Footnote 2: tide heights follow the harbour gauge.", "脚注二：潮位以港口水位计为准。"),
        ("Formula: pile capacity = section area x allowable stress.", "公式：桩承载力＝截面积×容许应力。"),
    ], pages=1, layout="footnote"),
]
