"""Original comic pages for the frozen evaluation corpus.

Each page is a schematic raster (panels, bubble outlines, textures) because
legible manga artwork needs a human illustrator. The translatable text, reading
order, region polygons and masks are authored and frozen here; the missing
artwork is declared as a per-sample gap.
"""

PAGE_W = 900
PAGE_H = 1300


def _grid(count):
    cols = 2
    rows = (count + 1) // 2
    margin, gutter = 40, 30
    cell_w = (PAGE_W - 2 * margin - (cols - 1) * gutter) // cols
    cell_h = (PAGE_H - 2 * margin - (rows - 1) * gutter) // rows
    panels = []
    for row in range(rows):
        for col in range(cols):
            x0 = margin + col * (cell_w + gutter)
            y0 = margin + row * (cell_h + gutter)
            panels.append((x0, y0, x0 + cell_w, y0 + cell_h))
    return panels[:count]


def _comic(num, lang, difficulty, tags, blocks, *, tone="solid", names=()):
    sid = f"com-{num:02d}"
    panels = _grid(len(blocks))
    rtl = "rtl_order" in tags
    cols = 2
    built = []
    for i, (source, target, bubble) in enumerate(blocks):
        if rtl:
            # Right-to-left reading: the right column is read first, top to
            # bottom, then the left column. Narrative order i therefore maps to
            # the right column for the first half and the left for the rest.
            rows = (len(blocks) + 1) // 2
            if i < rows:
                panel_index = i * cols + 1
            else:
                panel_index = (i - rows) * cols
        else:
            panel_index = i
        px0, py0, px1, py1 = panels[panel_index]
        bw = int((px1 - px0) * 0.72)
        bh = int((py1 - py0) * 0.42)
        bx0 = px0 + (px1 - px0 - bw) // 2
        by0 = py0 + (py1 - py0 - bh) // 2 + (i % 2) * 10
        bubble_rect = (bx0, by0, bx0 + bw, by0 + bh)
        pad = 8
        polygon = [bx0 + pad, by0 + pad, bx0 + bw - pad, by0 + pad,
                   bx0 + bw - pad, by0 + bh - pad, bx0 + pad, by0 + bh - pad]
        placement = [bx0 - 6, by0 - 6, bx0 + bw + 6, by0 - 6,
                     bx0 + bw + 6, by0 + bh + 6, bx0 - 6, by0 + bh + 6]
        if "vertical" in tags:
            direction = "vertical"
        elif "horizontal" in tags:
            direction = "horizontal"
        else:  # mixed_orientation: a real mix, not four vertical regions
            direction = "vertical" if i % 2 == 0 else "horizontal"
        built.append({
            "id": f"{sid}-b{i + 1:02d}",
            "order": i,
            "polygon": polygon,
            "placement": placement,
            "bubble_rect": bubble_rect,
            "bubble": bubble,
            "direction": direction,
            "min_font_px": 18,
            "source": source,
            "targets": [target] if isinstance(target, str) else list(target),
        })
    sample = {
        "feature": "comic",
        "id": sid,
        "lang": lang,
        "difficulty": difficulty,
        "tags": tags,
        "page": {"width": PAGE_W, "height": PAGE_H},
        "panels": panels,
        "page_tone": tone,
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
        "routes": ["ocr", "translate", "color_fill", "typeset", "export"],
        "gaps": [
            f"NOT VERIFIED: illustrated artwork not available for {sid} "
            "(deterministic schematic page, bubble geometry frozen)",
            f"NOT VERIFIED: human review not available for {sid}",
        ],
    }
    return sample


LONG_JA = ("この街の地下には、戦争の前に掘られた古い水路が今も残っていて、"
           "雨の日にはその水音が店の床の下を静かに流れていくのを、祖母は毎晩のように話してくれた。")
LONG_JA_2 = ("空が白み始めるころ、港の倉庫の屋根だけが先に光を受けて、"
             "まだ眠っている町の上に浮かんでいるように見えたが、その光はしばらく消えなかった。")

SAMPLES = [
    _comic(1, "ja", "easy", ["vertical", "rtl_order", "solid_bubble"], [
        ("おはよう。", "早上好。", "solid"),
        ("早いね。", "真早啊。", "solid"),
        ("今日は市場に行く。", "今天要去市场。", "solid"),
        ("一緒に行こう。", "一起去吧。", "solid"),
    ]),
    _comic(2, "ja", "easy", ["vertical", "rtl_order", "solid_bubble"], [
        ("この道、合ってる？", "这条路对吗？", "solid"),
        ("たぶん。", "大概吧。", "solid"),
        ("看板があった。", "有块招牌。", "solid"),
        ("じゃあ、こっちだ。", "那走这边。", "solid"),
    ]),
    _comic(3, "ja", "easy", ["vertical", "rtl_order", "solid_bubble"], [
        ("雨、やんだね。", "雨停了呢。", "solid"),
        ("まだ濡れてる。", "还湿着。", "solid"),
        ("傘、持ってきた？", "带伞了吗？", "solid"),
        ("持ってきたよ。", "带了。", "solid"),
    ]),
    _comic(4, "ja", "medium", ["vertical", "rtl_order", "solid_bubble", "honorific"], [
        ("先生、おはようございます。", "老师，早上好。", "solid"),
        ("おはよう。今日も早いね。", "早上好。今天也这么早。", "solid"),
        ("先生の授業が楽しみで。", "因为很期待老师的课。", "solid"),
        ("ありがとう。席について。", "谢谢。入座吧。", "solid"),
    ]),
    _comic(5, "ja", "medium", ["vertical", "rtl_order", "solid_bubble", "subject_ellipsis"], [
        ("もう食べた？", "已经吃了吗？", "solid"),
        ("まだ。", "还没。", "solid"),
        ("じゃあ、一緒に。", "那一起吧。", "solid"),
        ("うん、行こう。", "嗯，走吧。", "solid"),
    ]),
    _comic(6, "ja", "medium", ["vertical", "rtl_order", "solid_bubble", "number_unit"], [
        ("切符は二枚買った。", "买了两张票。", "solid"),
        ("三時のは？", "三点的呢？", "solid"),
        ("三時のは満席。", "三点的满座了。", "solid"),
        ("じゃあ四時にしよう。", "那改四点吧。", "solid"),
    ]),
    _comic(7, "ja", "medium", ["vertical", "rtl_order", "solid_bubble", "onomatopoeia"], [
        ("ざあざあ降ってきた。", "哗啦哗啦下起来了。", "solid"),
        ("屋根を叩いてる。", "在敲屋顶。", "solid"),
        ("こっちへ入って。", "到这边来。", "solid"),
        ("ありがとう。", "谢谢。", "solid"),
    ]),
    _comic(8, "ja", "medium", ["vertical", "rtl_order", "solid_bubble", "false_friend"], [
        ("この店、遠慮しないで食べていいよ。", "这家店不用客气，随便吃。", "solid"),
        ("本当に？", "真的？", "solid"),
        ("うん、遠慮は要らない。", "嗯，不需要客气。", "solid"),
        ("じゃあ、お言葉に甘えて。", "那我就不客气了。", "solid"),
    ]),
    _comic(9, "ja", "hard", ["vertical", "rtl_order", "screentone", "high_name_density"], [
        ("アオイ、そこをどいて。", "青井，让一下。", "screentone"),
        ("レン、これはアオイの席だ。", "莲，这是青井的座位。", "screentone"),
        ("ミオ、アオイが来たよ。", "澪，青井来了。", "screentone"),
        ("アオイ、レン、ミオ、もう帰る時間だ。", "青井、莲、澪，该回去了。", "screentone"),
    ], tone="screentone", names=[
        ("アオイ", "青井", [], "主角名字，统一译作青井"),
        ("レン", "莲", [], "配角名字，统一译作莲"),
        ("ミオ", "澪", [], "配角名字，统一译作澪"),
    ]),
    _comic(10, "ja", "hard", ["vertical", "rtl_order", "gradient", "high_name_density",
                               "subject_ellipsis", "long_sentence"], [
        ("ハル、この坂を上りきったところに古いパン屋があって、そこの窓から見える海は町でいちばんきれいだって祖母が言っていたけど、ハルはもうその店を知らないかもしれないね。",
         "小春，这个坡走到顶有家老面包店，奶奶说从那里的窗户看到的海是镇上最美的，不过小春可能已经不知道那家店了吧。", "gradient"),
        ("知ってるよ。ナツ、店はまだやってる。", "我知道。夏，店还开着。", "gradient"),
        ("ハル、ミナトも来る？", "小春，港也来吗？", "gradient"),
        ("ナツ、ミナトも誘って明日行こう。", "夏，也邀上港明天去吧。", "gradient"),
    ], tone="gradient", names=[
        ("ハル", "小春", [], "主角名字，统一译作小春"),
        ("ナツ", "夏", [], "配角名字，统一译作夏"),
        ("ミナト", "港", [], "配角名字，统一译作港"),
    ]),
    _comic(11, "ja", "hard", ["vertical", "rtl_order", "line_art", "high_name_density",
                               "honorific"], [
        ("シオリさん、ユウタさんがお呼びです。", "诗织女士，悠太在叫您。", "line_art"),
        ("ケイタさん、すぐに参ります。", "圭太先生，我马上过去。", "line_art"),
        ("シオリさん、ユウタさんはお待ちです。", "诗织女士，悠太在等您。", "line_art"),
        ("ケイタさん、ありがとうございます。", "圭太先生，谢谢您。", "line_art"),
    ], tone="line_art", names=[
        ("シオリ", "诗织", [], "主角名字，统一译作诗织"),
        ("ユウタ", "悠太", [], "配角名字，统一译作悠太"),
        ("ケイタ", "圭太", [], "配角名字，统一译作圭太"),
    ]),
    _comic(12, "ja", "hard", ["vertical", "rtl_order", "screentone", "high_name_density",
                               "number_unit", "onomatopoeia", "long_sentence"], [
        ("カナタ、三時のバスはもう出たけれど、四時二十分の便に乗れば夕方の市場には間に合うし、"
         "その時間ならソラもアサヒも一緒に行けると聞いている。",
         "彼方，三点的巴士已经开走了，不过坐四点二十分那班就能赶上傍晚的市场，"
         "而且听说那个时间空和朝日也能一起去。", "screentone"),
        ("ソラ、次は四時二十分だ。", "空，下一班是四点二十分。", "screentone"),
        ("カナタ、ソラ、アサヒがそっちでざわざわしてる。", "彼方、空，朝日在那邊吵吵嚷嚷的。", "screentone"),
        ("ソラ、カナタ、アサヒ、静かに。", "空、彼方、朝日，安静。", "screentone"),
    ], tone="screentone", names=[
        ("カナタ", "彼方", [], "主角名字，统一译作彼方"),
        ("ソラ", "空", [], "配角名字，统一译作空"),
        ("アサヒ", "朝日", [], "配角名字，统一译作朝日"),
    ]),
    _comic(13, "ja", "hard", ["mixed_orientation", "screentone", "long_sentence",
                               "high_name_density"], [
        (LONG_JA, "这座城市的地下还残留着战争前挖的古老水渠，下雨天那水声会从店铺地板下静静流过，祖母几乎每晚都讲给我听。", "screentone"),
        ("リク、ソウタから聞いた話は本当？", "陆，从苍太那里听来的故事是真的吗？", "screentone"),
        ("ミサキ、祖母は嘘をつかない。", "美咲，祖母不会说谎。", "screentone"),
        ("リク、ミサキ、ソウタ、雨が止んだよ。", "陆、美咲、苍太，雨停了。", "screentone"),
    ], tone="screentone", names=[
        ("リク", "陆", [], "主角名字，统一译作陆"),
        ("ミサキ", "美咲", [], "配角名字，统一译作美咲"),
        ("ソウタ", "苍太", [], "配角名字，统一译作苍太"),
    ]),
    _comic(14, "ja", "hard", ["mixed_orientation", "gradient", "high_name_density",
                               "false_friend", "long_sentence", "number_unit"], [
        (LONG_JA_2, "天空开始泛白的时候，港口仓库的屋顶先接住了光，看起来像浮在还在沉睡的小镇上方。", "gradient"),
        ("ユキ、ハナも誘って六時に港へ行こう。", "雪，也邀上花，六点去港口吧。", "gradient"),
        ("タク、ハナに先に行ってもらって。", "拓，让花先去吧。", "gradient"),
        ("ユキ、タク、ハナ、待って。", "雪、拓、花，等一下。", "gradient"),
    ], tone="gradient", names=[
        ("ユキ", "雪", [], "主角名字，统一译作雪"),
        ("タク", "拓", [], "配角名字，统一译作拓"),
        ("ハナ", "花", [], "配角名字，统一译作花"),
    ]),
    _comic(15, "ja", "medium", ["mixed_orientation", "line_art"], [
        ("この店、静かだね。", "这家店真安静。", "line_art"),
        ("昼はいつもこうだよ。", "白天总是这样。", "line_art"),
        ("窓が大きいから明るい。", "窗户大所以很亮。", "line_art"),
        ("長居したくなる。", "让人想久坐。", "line_art"),
    ], tone="line_art"),
    _comic(16, "ja", "medium", ["mixed_orientation", "screentone"], [
        ("外、少し暗くなった。", "外面有点暗了。", "screentone"),
        ("夕方だからね。", "因为是傍晚嘛。", "screentone"),
        ("灯りをつける？", "开灯吗？", "screentone"),
        ("まだいい。", "先不用。", "screentone"),
    ], tone="screentone"),
    _comic(17, "en", "easy", ["horizontal", "solid_bubble"], [
        ("Did you lock the door?", "你锁门了吗？", "solid"),
        ("I did, before we left.", "锁了，我们走之前锁的。", "solid"),
        ("Then we can go.", "那可以走了。", "solid"),
        ("Let us hurry.", "我们快点吧。", "solid"),
    ]),
    _comic(18, "en", "easy", ["horizontal", "solid_bubble"], [
        ("The coffee is cold.", "咖啡凉了。", "solid"),
        ("Mine too.", "我的也是。", "solid"),
        ("Should we order again?", "要再点一杯吗？", "solid"),
        ("No, let us finish.", "不用，喝完吧。", "solid"),
    ]),
    _comic(19, "en", "medium", ["horizontal", "gradient"], [
        ("The light in this room is strange.", "这个房间的光线很奇怪。", "gradient"),
        ("It changes at four.", "四点会变。", "gradient"),
        ("Then we should wait.", "那我们该等等。", "gradient"),
        ("We have time.", "我们有时间。", "gradient"),
    ], tone="gradient"),
    _comic(20, "en", "medium", ["horizontal", "screentone"], [
        ("The parcel came while you were out.", "你出去的时候包裹到了。", "screentone"),
        ("Is it the books?", "是书吗？", "screentone"),
        ("It is heavy, so probably.", "很重，大概是。", "screentone"),
        ("Let us open it downstairs.", "我们下楼拆吧。", "screentone"),
    ], tone="screentone"),
]
