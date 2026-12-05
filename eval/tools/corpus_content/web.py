"""Original frozen web pages for the evaluation corpus.

Each page carries a body of 800-2000 Unicode characters, navigation and footer
boilerplate with frozen DOM paths, and for the JS variants a static shell plus
the rendered DOM. Body text is authored here, not scraped.
"""


def _u(uid, text, target, *, label="body", tag="p", dom=None, row=None):
    unit = {
        "unit_id": uid,
        "text": text,
        "target": target,
        "label": label,
        "tag": tag,
        "dom_path": dom or uid,
    }
    if row is not None:
        unit["row"] = row
    return unit


def _media(sid, table, items, figure):
    """Build table/list/figure body units for a mixed-media page.

    ``table`` is a list of rows, each row a list of (source, target) cells.
    ``items`` is a list of (source, target) list items. ``figure`` is a
    (source, target) caption pair, or None to omit the image.
    """
    units = []
    for r, row_cells in enumerate(table):
        for c, (source, target) in enumerate(row_cells):
            units.append(_u(f"{sid}-t{r}-{c}", source, target, tag="td", row=r,
                            dom=f"body/article/table/tr[{r + 1}]/td[{c + 1}]"))
    for i, (source, target) in enumerate(items):
        units.append(_u(f"{sid}-l{i + 1}", source, target, tag="li",
                        dom=f"body/article/ul/li[{i + 1}]"))
    if figure is not None:
        source, target = figure
        units.append(_u(f"{sid}-fig", source, target, tag="figcaption",
                        dom="body/article/figure/figcaption"))
    return units


def _boiler(nav, footer):
    units = []
    for i, text in enumerate(nav):
        units.append(_u(f"nav-{i + 1}", text, None, label="navigation",
                        tag="a", dom=f"body/nav/a[{i + 1}]"))
    units.append(_u("footer", footer, None, label="footer", tag="p", dom="body/footer/p"))
    return units


def _web(num, lang, difficulty, tags, title, paragraphs, *, nav=(), footer="", rendered=False,
         figure=False, media=None, names=()):
    sid = f"web-{num:02d}"
    units = [_u(f"{sid}-title", title, paragraphs[0][1], tag="h1",
                dom="body/article/h1")]
    for i, (source, target) in enumerate(paragraphs[1:], 2):
        tag = "p"
        units.append(_u(f"{sid}-p{i:02d}", source, target, tag=tag,
                        dom=f"body/article/p[{i - 1}]"))
    if media:
        units.extend(_media(sid, media["table"], media["items"], media["figure"]))
    units.extend(_boiler(nav, footer))
    return {
        "feature": "web",
        "id": sid,
        "lang": lang,
        "difficulty": difficulty,
        "tags": tags,
        "title": title,
        "units": units,
        "rendered": rendered,
        "figure": figure,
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
        "routes": (["render", "extract", "translate", "export"] if rendered
                   else ["extract", "translate", "export"]),
        "gaps": [f"NOT VERIFIED: human review not available for {sid}"],
    }


SAMPLES = [
    _web(1, "ja", "easy", ["static_article", "honorific"],
         "市立図書館の開館時間が変わります",
         [
             ("市立図書館の開館時間が変わります",
              "市立图书馆的开馆时间将有所调整"),
             ("市立図書館は来月から、平日の開館時間を午前九時から午後八時までに延長します。"
              "佐藤さんによると、夜間の利用を望む声が昨年から増えていたということです。",
              "市立图书馆将从下个月起，把工作日的开馆时间延长为上午九点到晚上八点。"
              "据佐藤女士介绍，希望夜间使用的意见从去年开始增多。"),
             ("館長の田中さんは、学生と仕事帰りの利用者が増えることを期待していると話しました。"
              "田中さんは「静かに勉強できる場所を長く提供したい」と説明しました。",
              "馆长田中先生说，期待学生和下班后来馆的人增加。"
              "田中先生解释说：“我们希望更长时间地提供可以安静学习的地方。”"),
             ("土曜日と日曜日はこれまで通り午後六時に閉館します。"
              "祝日は開館しますが、整理日は休館します。",
              "周六和周日仍按以往下午六点闭馆。"
              "节假日开馆，整理日休馆。"),
             ("利用者カードの更新は受付で行えます。"
              "混雑を避けるため、平日の午前中に来館することをおすすめします。",
              "借阅证的更新可在一楼服务台办理。"
              "为避免拥挤，建议在工作日上午来馆。"),
             ("詳しい日程は館内の掲示と公式サイトでお知らせします。"
              "問い合わせは受付の佐藤さんまでお願いします。",
              "详细日程将通过馆内告示和官方网站通知。"
              "咨询请联系服务台的佐藤女士。"),
             ("延長の対象は平日だけで、日曜日はこれまで通り午後五時に閉館します。"
              "夜間の警備は外部の会社に委託する予定で、職員の勤務時間も一部入れ替わります。",
              "延长对象仅为工作日，周日仍按以往下午五点闭馆。"
              "夜间警卫视计划委托外部公司，职员的勤务时间也会部分调整。"),
             ("利用者からは歓迎の声が出ている一方で、夜間の帰り道が心配だという意見も届いています。"
              "市は駅までの道に街灯を増やす方針で、九月の議会に案を出す予定です。",
              "使用者中既有欢迎的声音，也有人担心夜间回家的路。"
              "市里计划增加通往车站的道路照明，并将在九月议会提出方案。"),
             ("館長の田中さんは、開館時間だけでなく、返却期限の延長や一度に借りられる冊数の増加も"
              "あわせて検討していると説明しました。",
              "馆长田中先生说明，不仅开馆时间，延长借阅期限和增加一次可借册数也在一并研究。"),
             ("館内には、小さな声で話せる予約制の部屋が二つあります。"
              "一回一時間までで、三人以上で利用する場合は前日までの申し込みが必要です。",
              "馆内有两间可小声交谈的预约制房间。一次限一小时，三人以上使用需提前一天申请。"),
             ("新しい時間に合わせて、九月からは最寄りのバス停の時刻表も変わります。"
              "案内は正面入口と市の広報に掲載し、希望者には受付で印刷したものをお渡しします。",
              "配合新的时间，九月起最近公交站的时刻表也会变化。"
              "通知将张贴在正门和市公报上，需要的可在服务台领取打印件。"),
             ("佐藤さんは、夜間の利用が増えれば職員を一人増やす必要があるとも話しています。"
              "市の担当者は、まず半年間の利用状況を見てから判断すると答えました。",
              "佐藤女士还说，如果夜间使用增加，可能需要增加一名职员。"
              "市里的负责人回答说，先观察半年的使用情况再作判断。"),
             ("図書館の正面には、新しい時間を記した大きな掲示が九月一日から出ます。"
              "点字と英語の案内も同時に用意し、受付でも同じ内容を配ります。",
              "图书馆正门将从九月一日起张贴写有新时间的大告示。"
              "同时准备盲文和英文指引，服务台也发放同样内容。"),
             ("休館日は毎月第二月曜日で、返却ポストは終日利用できます。"
              "返却された本は、翌朝に職員が確認してから棚に戻します。",
              "休馆日为每月第二个周一，还书箱全天可用。归还的书由职员次日早晨确认后再放回书架。"),
         ],
         nav=["ホーム", "お知らせ", "アクセス"],
         footer="市立図書館 〒160-0000 東京都新宿区"),
    _web(2, "ja", "easy", ["static_article", "long_sentence"],
         "商店街の朝",
         [
             ("商店街の朝", "商店街的早晨"),
             ("朝の商店街は、店先に並んだ野菜の匂いと、自転車のベルと、魚屋の威勢のいい声が混ざり合って、"
              "まるで町全体がひとつの台所みたいに賑やかだった。",
              "清晨的商店街，店前蔬菜的气味、自行车的铃声和鱼店响亮的吆喝混在一起，"
              "整个小镇就像一个热闹的大厨房。"),
             ("七時を過ぎると、通勤する人と買い物に来た人が同じ道を行き交う。"
              "パン屋の前には小さな列ができる。",
              "过了七点，上班的人和来买东西的人在同一条路上往来。面包店前排起小队。"),
             ("八百屋の主人は、毎朝五時に市場から戻る。"
              "店を開ける前に、通りをほうきで掃くのが日課だ。",
              "蔬菜店老板每天早上五点从市场回来。开店前用扫帚清扫街道是他的日常。"),
             ("喫茶店の窓には、開店を知らせる小さな札が下がる。"
              "常連はその札を見てから中に入る。",
              "咖啡店的窗上挂着告知开店的小牌子。老顾客看到牌子才进去。"),
             ("昼になると人通りは一度落ち着く。"
              "夕方にはまた、買い物袋を下げた人でにぎわう。",
              "到了中午人流会暂时平静。傍晚又会因提着购物袋的人而热闹起来。"),
             ("市場の入口には、その日の天気と潮の満ち引きを書いた小さな黒板がある。"
              "買い物に来た人は、まずそれを読んでから店を選ぶ。",
              "市场入口有一块小黑板，写着当天的天气和潮汐。"
              "来买东西的人先看它，再选择店铺。"),
             ("八百屋の主人は、旬の野菜を一日のうちに三回入れ替える。"
              "昼を過ぎると値段が少し下がり、夕方には売り切れることが多い。",
              "蔬菜店老板一天会换三次时令蔬菜。过了中午价格会稍降，傍晚常常卖完。"),
             ("魚屋では、朝に揚がった魚を氷の上に並べ、昼には別の魚が加わる。"
              "常連は氷の溶け具合を見て鮮度を判断するという。",
              "鱼店把早晨捕捞的鱼摆在冰上，中午又会加上别的鱼。"
              "据说老顾客会看冰的融化程度判断新鲜度。"),
             ("喫茶店の主人は、開店前に通りを掃き、椅子を拭く。"
              "新聞を読みに来る人と、待ち合わせに使う人が同じ席を譲り合っている。",
              "咖啡店老板开店前扫街、擦椅子。"
              "来看报的人和用来碰面的人会互相让座。"),
             ("八百屋の店先には、その日の献立を書いた紙が貼られることがある。"
              "買い物に迷う人は、それを見て野菜を選ぶ。",
              "蔬菜店门口有时会贴出写着当天菜谱的纸。拿不定主意的人看着它选菜。"),
             ("魚屋の主人は、朝の競りで買った魚の数を手帳に書く。"
              "昼に数を数え直し、残りを別の店に回すこともある。",
              "鱼店老板把早市拍到的鱼的数量写进手册。中午重新清点，有时会把剩下的分给别的店。"),
             ("喫茶店の窓辺には、常連が置いていった本が三冊並ぶ。"
              "誰が読んでもいいが、持ち帰る人は必ず店主に声をかける。",
              "咖啡店窗边并排放着老顾客留下的三本书。谁都可以读，但带走的人一定要跟店主说一声。"),
             ("市場の端には、買い物の途中で休めるように長い椅子が置かれている。"
              "朝は高齢の人が、昼は子ども連れが使うことが多く、椅子の数は三つしかない。",
              "市场一端放着长椅，方便购物途中休息。早上多是年长者，中午多是带孩子的人，椅子只有三把。"),
             ("雨の日は店の前にひさしが広がり、商品が濡れないように工夫されている。"
              "店主たちは天気を見ながら、開店の時間を少し早めることもある。",
              "雨天时店前会撑开遮篷，设法不让商品淋湿。店主们一边看天气，一边有时会稍微提前开门。"),
             ("通りを抜けたところに小さな公園があり、買い物袋を置いて一息つく人がいる。"
              "公園の時計は少し遅れていて、それもこの町らしいと笑われている。",
              "穿出街道有一处小公园，有人把购物袋放下歇口气。公园的钟稍慢，人们笑说这也像这个小镇。"),
         ],
         nav=["ホーム", "特集", "地図"],
         footer="商店街振興組合 広報担当"),
    _web(3, "ja", "medium", ["static_article", "long_sentence", "number_unit"],
         "八月の市場調査",
         [
             ("八月の市場調査", "八月的市场调查"),
             ("八月の調査では、町の三つの市場を訪れ、合わせて百二十軒の店を確認しました。"
              "昨年より十五軒多く、開店時間は平均で二十分早くなっています。",
              "八月的调查走访了镇上的三个市场，共确认一百二十家店铺。比去年多十五家，"
              "开门时间平均提前了二十分钟。"),
             ("朝市の利用者は一日およそ六百人で、そのうち四割が観光客でした。"
              "観光客の平均滞在時間は一時間半を超えています。",
              "早市的使用者每天约六百人，其中四成是游客。游客平均停留时间超过一个半小时。"),
             ("調査を担当した森さんは、店の数だけでなく、通路の幅や休憩できる場所も記録したと話しています。"
              "高齢の利用者にとって、椅子の位置は買い物のしやすさを大きく左右するからです。",
              "负责调查的森女士表示，不仅记录了店铺数量，还记录了通道宽度和可以休息的地方。"
              "对年长使用者来说，椅子的位置会极大影响购物的便利程度。"),
             ("九月には二回目の調査を行い、夏と秋の違いを比べる予定です。"
              "結果は十月の報告会で公開します。",
              "九月将进行第二次调查，比较夏秋差异。结果将在十月的报告会上公开。"),
             ("報告会は市役所の三階会議室で、午後二時から四時まで開かれます。"
              "参加は無料で、事前の申し込みは不要です。",
              "报告会将在市政府三楼会议室举行，时间为下午两点到四点。免费参加，无需提前报名。"),
             ("調査の記録は、市場ごとに色の違う用紙に分けられた。"
              "青は朝市、黄は中央市場、白は駅前の市場を表している。",
              "调查记录按市场分在不同颜色的纸上。蓝色是早市，黄色是中央市场，白色是车站前市场。"),
             ("通路の幅を測る作業は午前中に行われ、買い物客の通行を妨げないよう、"
              "二人一組で短時間に済ませた。",
              "测量通道宽度的工作在上午进行，为避免妨碍购物者通行，两人一组迅速完成。"),
             ("休憩場所の調査では、日陰の有無だけでなく、座面の高さと手すりの位置も記録した。"
              "高齢の利用者にとっては、立ち上がりやすさが重要だからである。",
              "调查休息场所时，不仅记录有无阴凉，还记录了座面高度和扶手位置。"
              "因为对年长使用者来说，是否容易起身很重要。"),
             ("三つの市場のうち、最も古いのは中央市場で、開設から六十年以上が経つ。"
              "床の石は一部がすり減り、雨の日には水がたまるという指摘もあった。",
              "三个市场中最古老的是中央市场，开设已超过六十年。"
              "有意见指出部分地面石板磨损，雨天会积水。"),
             ("調査の結果は、市場ごとの表と、三つの市場をまとめた表の二種類でまとめる予定である。"
              "表の数字は、現地で書いた記録と翌日に照合する。",
              "调查结果计划整理成按市场的表格和三市场汇总表两种。表中的数字将在第二天与现场记录核对。"),
             ("森さんは、数字の横に短いメモを残すよう心がけた。"
              "数字だけでは分からない理由を、後から読み返せるようにするためだ。",
              "森女士注意在数字旁留下简短备注。这样以后能回看数字之外的原因。"),
             ("九月の調査では、同じ項目に加えて、店の前の段差の高さも測る。"
              "車いすやベビーカーで通りやすいかを確かめるためである。",
              "九月调查时，在相同项目之外还会测量店前台阶的高低差。这是为了确认轮椅和婴儿车是否容易通行。"),
             ("調査の表には、店の名前を書かない欄を設けた。"
              "個人の店が多く、名前を出すことについて同意を得ていなかったためである。"
              "その代わり、場所が分かるように通りの名前と番地を記録した。",
              "调查表中设置了不写店名的栏目。因为个体店铺较多，事先没有取得公开店名的同意。"
              "作为替代，记录了街道名称和门牌号，以便了解位置。"),
         ],
         nav=["ホーム", "調査報告", "問い合わせ"],
         footer="市役所 産業振興課"),
    _web(4, "ja", "medium", ["static_article", "subject_ellipsis", "high_name_density"],
         "港の倉庫を巡る記録",
         [
             ("港の倉庫を巡る記録", "巡访港口仓库的记录"),
             ("港の古い倉庫を調べるため、ミナとハル、それにソラの三人が現地を訪れた。"
              "ミナは建物の構造を、ハルは使われ方の変化を、ソラは周辺の道の記録を担当した。",
              "为了调查港口的旧仓库，米娜、哈鲁和索拉三人走访了现场。"
              "米娜负责建筑结构，哈鲁负责使用方式的变化，索拉负责周边道路的记录。"),
             ("ミナが最初に気づいたのは、倉庫の窓の形だった。"
              "ハルは、船から荷を下ろすための滑車がまだ残っていると話した。",
              "米娜首先注意到的是仓库窗户的形状。哈鲁说，用来从船上卸货的滑轮还保留着。"),
             ("ソラは、倉庫の裏手に続く細い道を地図に書き込んだ。"
              "ミナとハルは、その道がかつて荷車の通り道だったと推測した。",
              "索拉把通往仓库后方的窄道画进了地图。米娜和哈鲁推测，那条路过去是货车通行的路。"),
             ("三人は、倉庫を保存するか取り壊すかを決める前に、もう一度冬の海を見るべきだと話し合った。"
              "ソラは、季節によって建物の傷み方が違うと指摘した。",
              "三人讨论认为，在决定保存还是拆除仓库之前，应该再看一次冬天的海。"
              "索拉指出，不同季节建筑受损的方式不同。"),
             ("記録は写真と文章にまとめ、来月の委員会に提出する。"
              "ミナは「数字だけでは見えないものが残っている」と話した。",
              "记录将整理成照片和文章，下个月提交委员会。米娜说：“还有些东西是数字看不出来的。”"),
             ("倉庫の壁には、荷の種類を示す番号が薄く残っていた。"
              "ミナはその番号を一つずつ読み取り、写真の番号と照らし合わせた。",
              "仓库墙上还残留着标示货物种类的淡色编号。米娜逐一读出编号，与照片编号对照。"),
             ("ハルは、倉庫の使い方が時代とともに変わったことを記録した。"
              "戦後は食料、その後の高度成長期には部品が保管されていたという。",
              "哈鲁记录了仓库用途随时代变化的情况。"
              "据说战后存放食品，之后的高度增长期存放零件。"),
             ("ソラは、倉庫の前の道がかつて線路だった可能性を指摘した。"
              "地面の下から古いレールの一部が見つかったためである。",
              "索拉指出仓库前的道路可能曾是铁轨。因为从地下发现了部分旧铁轨。"),
             ("三人は、記録を一冊の報告書にまとめる前に、もう一度同じ季節に現地を訪れるべきだと話し合った。"
              "冬の海風は壁の傷みを早めるからだ。",
              "三人讨论认为，在把记录整理成一份报告书之前，应该在同一季节再访现场。因为冬季海风会加速墙面损坏。"),
             ("ミナは、倉庫の屋根に使われている木材の種類を記録した。"
              "地元で採れた材木が使われている可能性があるという。",
              "米娜记录了仓库屋顶所用木材的种类。据说可能使用了当地采伐的木材。"),
             ("ハルは、倉庫の近くに住んでいた人から話を聞いた。"
              "子どものころ、荷下ろしの音で朝が始まったと語っていた。",
              "哈鲁采访了曾住在仓库附近的人。那人说小时候早晨是从卸货声中开始的。"),
             ("ソラは、記録の最後に「この倉庫を残すかどうかは、使う人の意見を聞いてから決めるべきだ」と書いた。"
              "三人はその一文を報告書の冒頭に移すことにした。",
              "索拉在记录末尾写道“是否保留这座仓库，应该先听取使用者的意见再决定”。"
              "三人决定把这句话移到报告书开头。"),
             ("報告書の写真には、撮影した向きと高さを添えた。"
              "同じ場所から撮り直したときに、変化を比べやすくするためである。"
              "写真の番号は、報告書の章立てと同じ順に並べることにした。",
              "报告书的照片附上了拍摄方向和高度。这样在同一地点重拍时更容易比较变化。"
              "照片编号决定按报告书章节顺序排列。"),
         ],
         nav=["ホーム", "記録", "委員会"],
         footer="港町文化財調査会",
         names=[
             ("ミナ", "米娜", [], "调查者名字，统一译作米娜"),
             ("ハル", "哈鲁", [], "调查者名字，统一译作哈鲁"),
             ("ソラ", "索拉", [], "调查者名字，统一译作索拉"),
         ]),
    _web(5, "ja", "medium", ["js_rendered", "long_sentence"],
         "喫茶こもれびの本日のおすすめ",
         [
             ("喫茶こもれびの本日のおすすめ", "咖啡馆木漏れ日的今日推荐"),
             ("本日は、朝に焼いたばかりのりんごのパウンドケーキと、"
              "浅煎りの豆を使ったアイスコーヒーを用意しています。",
              "今天我们准备了早上刚烤好的苹果磅蛋糕，以及用浅烘焙豆制作的美式冰咖啡。"),
             ("りんごは近くの農園から届いたもので、皮ごと煮てから生地に混ぜています。"
              "甘さは控えめにしてあるので、コーヒーの苦みとよく合います。",
              "苹果来自附近的农场，连皮煮过之后拌入面糊。甜度控制得较低，和咖啡的苦味很搭。"),
             ("店内の席は、窓側に四人掛けが二つ、奥に二人掛けが三つあります。"
              "混雑時は九十分ほどでお席を空けていただく場合があります。",
              "店内座位有窗边四人桌两张、里面两人桌三张。拥挤时可能会请您在九十分钟左右让出座位。"),
             ("このページは店内の端末で表示するために作られており、"
              "営業時間と在庫は開店時に自動で更新されます。",
              "本页面是为了在店内终端显示而制作的，营业时间和库存会在开店时自动更新。"),
             ("ご注文はカウンターでお願いします。"
              "テイクアウトの容器は店内でもご利用いただけます。",
              "点单请到柜台。外带容器在店内也可以使用。"),
             ("店内の机は、以前は倉庫として使われていた建物の梁をそのまま残している。"
              "天井が高いので、夏は扇風機だけでも涼しい。",
              "店里的桌子保留了这栋建筑过去作为仓库时的梁。天花板高，夏天只开风扇也很凉快。"),
             ("コーヒーは一杯ずつ淹れ、豆の重さを毎回はかる。"
              "抽出の時間は三分を目安にし、客の好みに合わせて少し調整する。",
              "咖啡一杯一杯冲泡，每次称量咖啡豆重量。萃取时间以三分钟为目标，并根据客人喜好稍作调整。"),
             ("ケーキは朝と昼の二回焼く。"
              "売り切れた場合は、次の焼き上がりまでの時間をカウンターの札に書いて知らせる。",
              "蛋糕早晚各烤一次。卖完时，会把到下次出炉的时间写在柜台牌子上告知。"),
             ("店の奥には小さな本棚があり、常連が持ち寄った本が並んでいる。"
              "持ち帰りたい場合は、カウンターで一言伝える決まりになっている。",
              "店里有小书架，摆着老顾客带来的书。想带走的话，规矩是在柜台说一声。"),
             ("店の入口には、その日の豆の産地と焙煎の日付を書いた小さな板が掛かっている。"
              "産地が変わった日は、板の文字を書き換えてから開店する。",
              "店门口挂着小板子，写着当天咖啡豆的产地和烘焙日期。产地变化的日子，会改写板上的字再开店。"),
             ("席の数は全部で十あるが、混雑時は二人用の机を一つにして四人で使うこともある。"
              "その場合は、椅子を奥の棚から出す。",
              "座位一共十个，拥挤时也会把两人桌拼起来供四人使用。那种情况下，椅子从里面的架子上拿。"),
             ("店主は、開店前に近くのパン屋からパンを届けてもらう。"
              "焼き立ての時間に合わせて、毎朝同じ時刻に受け取る。",
              "店主在开店前请附近的面包店送来面包。配合出炉时间，每天早上在同一时刻收货。"),
             ("店の奥の机は、二人で向かい合って座れる大きさにしている。"
              "話が長くなりそうな客には、この席を案内することが多い。",
              "店里的桌子做成两人相对而坐的大小。看起来会谈得比较久的客人，常被安排到这个座位。"),
             ("閉店の三十分前になると、店主は新しい豆を少量だけ焙煎する。"
              "翌朝の分を用意しながら、常連と少し話をする時間でもある。"
              "会計のあと、店主が豆の挽き方を尋ねることがある。",
              "关店前三十分钟，店主会少量烘焙新豆。这既是准备第二天的份，也是和老顾客聊几句的时间。"
              "结账后，店主有时会询问咖啡豆的研磨方式。"),
         ],
         nav=["メニュー", "アクセス", "ブログ"],
         footer="喫茶こもれび 営業時間 8:00-18:00",
         rendered=True),
    _web(6, "ja", "medium", ["mixed_media_table", "high_name_density"],
         "春の収穫量と出荷先",
         [
             ("春の収穫量と出荷先", "春季收获量与出货地"),
             ("春の収穫量をまとめた。ナオとリクが畑を、サキが出荷先を担当した。"
              "ナオの記録によると、今年の収穫は天候に恵まれたという。",
              "汇总了春季收获量。奈绪和陆负责田地，咲负责出货地。"
              "根据奈绪的记录，今年的收成得益于好天气。"),
             ("ナオは、収穫の時期を一週間早めたと説明した。"
              "リクは、その判断が作業の負担を減らしたと付け加えた。",
              "奈绪说明将收获期提前了一周。陆补充说，这个判断减轻了作业负担。"),
             ("出荷先は三か所で、サキがそれぞれの数量と到着日を表にまとめた。"
              "サキは、輸送の時間帯を変えることで鮮度が保てると話した。",
              "出货地有三处，咲把各自的数量和到达日期整理成表格。"
              "咲表示，改变运输时段可以保持新鲜度。"),
             ("ナオとリクは来週、残りの畑を確認する。"
              "サキはその結果を受けて、出荷の順番を調整する予定だ。",
              "奈绪和陆下周将确认剩余田地。咲将根据结果调整出货顺序。"),
             ("写真は収穫の翌朝に撮影したもので、箱の並び順は出荷の順番と一致している。"
              "ナオは「記録と現場を一緒に見てほしい」と話した。",
              "照片拍摄于收获次日早晨，箱子的排列顺序与出货顺序一致。"
              "奈绪说：“希望大家把记录和现场一起看。”"),
             ("収穫の記録は、畑ごとに色分けした地図に書き込まれた。"
              "ナオは作業の順番を、リクは天気を、サキは出荷の時刻を担当した。",
              "收获记录写进了按田地分色的地图。奈绪负责作业顺序，陆负责天气，咲负责出货时刻。"),
             ("春野農園では、収穫した作物の一部を近くの学校に届けている。"
              "ナオはその量も記録に加え、来年は回数を増やしたいと話した。",
              "春野农场会把部分收成送到附近的学校。奈绪也把这部分数量加入记录，并表示明年想增加次数。"),
             ("写真の箱は、出荷の順番に合わせて左から並べられている。"
              "サキは箱の側面に小さな番号を書き、表の番号と一致させた。",
              "照片中的箱子按出货顺序从左排列。咲在箱子侧面写了小号，与表格编号一致。"),
             ("リクは、来月から作業日誌を一枚にまとめる案を出した。"
              "ナオとサキは、慣れるまで時間がかかるかもしれないと笑いながら同意した。",
              "陆提出下个月起把作业日志汇总成一页的方案。奈绪和咲笑着同意，说可能要到习惯为止需要时间。"),
             ("ナオは、収穫の前に必ず畑の端から端まで歩いて、作物の様子を確かめる。"
              "その日に採る量は、歩き終えてから決めるという。",
              "奈绪在收获前一定从田地一端走到另一端，确认作物状态。当天采摘的量走完之后才决定。"),
             ("リクは、雨のあとの畑に入る前に、土の硬さを手で確かめる。"
              "機械を入れるかどうかを決めるためだ。",
              "陆在雨后进入田里之前，用手确认土壤的硬度。这是为了决定是否让机械进入。"),
             ("サキは、出荷先からの連絡を一冊のノートにまとめている。"
              "電話の内容も、その日のうちに書き残す。",
              "咲把来自出货地的联络汇总在一本笔记里。电话内容也会在当天写下。"),
             ("記録の表には、作業した人の名前と時間を書き込む欄がある。"
              "誰がどの畑を担当したか、後から確認できるようにするためだ。",
              "记录表中有填写作业者姓名和时间的栏目。这样之后能确认谁负责了哪块田。"),
             ("サキは、出荷先の担当者と電話で話した内容を、日付と時刻を添えて残す。"
              "次に連絡するとき、前回の話を思い出せるようにするためである。"
              "ナオは、収穫のあとに使った道具を洗ってから片付ける。",
              "咲把与出货地负责人电话沟通的内容，附上日期和时间保留。"
              "这是为了下次联系时能想起上次谈的内容。奈绪则在收获后先洗净工具再收拾。"),
         ],
         nav=["ホーム", "収穫記録", "出荷表"],
         footer="春野農園 記録係",
         figure=True,
         media={
             "table": [
                 [("作物", "作物"), ("数量", "数量"), ("出荷先", "出货地")],
                 [("春小麦", "春小麦"), ("八トン", "八吨"), ("北市場", "北市场")],
                 [("いちご", "草莓"), ("二トン", "两吨"), ("中央市場", "中央市场")],
             ],
             "items": [
                 ("朝どり野菜", "清晨采摘的蔬菜"),
                 ("箱詰め果物", "装箱水果"),
                 ("出荷前の検品", "出货前的检验"),
             ],
             "figure": ("収穫後の畑の写真", "收获后的田地照片"),
         },
         names=[
             ("ナオ", "奈绪", [], "记录者名字，统一译作奈绪"),
             ("リク", "陆", [], "记录者名字，统一译作陆"),
             ("サキ", "咲", [], "记录者名字，统一译作咲"),
         ]),
    _web(7, "en", "medium", ["static_article", "false_friend", "long_sentence"],
         "The Slow Repair of a Neighbourhood",
         [
             ("The Slow Repair of a Neighbourhood", "一个街区的缓慢修复"),
             ("When the council finally approved the repair of the old footbridge,"
              " the residents who had waited four winters for a decision were not relieved"
              " so much as tired, because the work was scheduled to begin only after"
              " another round of surveys and a public meeting in the spring.",
              "当议会终于批准修复旧人行桥时，等了四个冬天才等到决定的居民与其说松了一口气，"
              "不如说已经疲惫，因为工程安排在又一轮调查和春季公开会议之后才开始。"),
             ("The committee eventually published a timetable, and the neighbours read it"
              " precisely because the dates had changed twice before.",
              "委员会最终公布了一份时间表，邻居们仔细阅读，是因为日期此前已经改过两次。"),
             ("A bakery on the corner kept its lights on later than usual during the survey weeks.",
              "调查的那几周，街角的面包店比平时更晚关灯。"),
             ("The footbridge itself is narrow, and the handrail on the eastern side has been"
              " missing since the storm, so people cross in single file and hold the children"
              " close when the wind comes up from the river.",
              "人行桥本身很窄，东侧的扶手在那场暴风雨后一直缺失，所以人们排成一列通过，"
              "起风时把孩子拉得很近。"),
             ("No one claims the repair will be quick. The residents simply want the next"
              " announcement to match the work that follows it.",
              "没有人认为修复会很快完成。居民只是希望下一次公告能与随后的施工相符。"),
             ("The bridge was closed for two days in March after a loose board was found"
              " during a routine walk, and the residents who reported it were thanked at"
              " the next meeting.",
              "三月，例行散步时发现一块松动的木板，桥关闭了两天，报告此事的居民在下次会议上受到感谢。"),
             ("Helen's photographs, taken from the same spot every week, now fill a folder"
              " that the committee uses to compare the winter damage with the spring repairs.",
              "海伦每周从同一地点拍摄的照片已装满一个文件夹，委员会用它比较冬季损坏与春季修复。"),
         ],
         nav=["Home", "News", "Contact"],
         footer="Riverside Residents Association"),
    _web(8, "en", "hard", ["static_article", "high_name_density", "long_sentence",
                            "number_unit"],
         "Three Keepers of the North Light",
         [
             ("Three Keepers of the North Light", "北灯塔的三位守护者"),
             ("Ada, Milo and Ruth have kept the north light running for eleven years,"
              " and in that time they have replaced the lens twice, repainted the tower"
              " three times and recorded more than four thousand nights of weather in"
              " a ledger that now fills two shelves.",
              "艾达、迈洛和露丝守护北灯塔已经十一年，其间他们更换过两次透镜，"
              "粉刷过三次塔身，并在一本如今占满两层书架的手册里记录了四千多个夜晚的天气。"),
             ("Ada checks the lamp at six every morning, Milo repairs the stairs, and Ruth"
              " answers the letters that arrive from schools and museums.",
              "艾达每天早上六点检查灯，迈洛修理楼梯，露丝回复学校和博物馆寄来的信。"),
             ("The three keepers disagree about many things, including the colour of the door,"
              " but they agree that the light must be visible from the southern channel"
              " before the fishing boats leave at five.",
              "三位守护者在很多事情上意见不同，包括门的颜色，但他们都同意，"
              "灯光必须在渔船五点出海前从南航道就能看见。"),
             ("Milo says the tower is colder than the harbour in winter, and Ruth says the"
              " letters are warmer than the lamp, and Ada says both of them talk too much"
              " when there is work to do.",
              "迈洛说冬天塔里比港口更冷，露丝说信件比灯更温暖，艾达则说该干活的时候两人话太多。"),
             ("This spring the keepers will train two new volunteers, and the ledger will gain"
              " another page with three more names on it.",
              "今年春天，守护者将培训两名新志愿者，手册会多出一页，上面再添三个名字。"),
             ("Ruth's letters are kept in a wooden cabinet behind the stairs, arranged by year,"
              " and every reply is copied into the same ledger that holds the weather records.",
              "露丝的信件按年份收在楼梯后的木柜里，每封回信都抄进记录天气的同一本手册。"),
             ("Milo painted the stair rail in 2019 and again in 2023, and he jokes that the"
              " tower has more coats of paint than the lighthouse has windows.",
              "迈洛在二零一九年和二零二三年两次粉刷楼梯扶手，他开玩笑说塔上的油漆层数比灯塔的窗户还多。"),
         ],
         nav=["Home", "Archive", "Visit"],
         footer="North Light Trust, founded 1974",
         names=[
             ("Ada", "艾达", [], "keeper name"),
             ("Milo", "迈洛", [], "keeper name"),
             ("Ruth", "露丝", [], "keeper name"),
         ]),
    _web(9, "en", "hard", ["js_rendered", "high_name_density", "long_sentence"],
         "Field Notes from the East Marsh",
         [
             ("Field Notes from the East Marsh", "东沼泽的野外笔记"),
             ("The survey team, led by Nora and joined by Ellis and Sam, spent six days in the"
              " east marsh measuring water levels, photographing reed beds and counting birds"
              " at dawn and dusk, and by the fourth day the notebooks were already full of"
              " small corrections that only the people on site could have made.",
              "由诺拉带领、埃利斯和山姆加入的调查队在东部沼泽待了六天，"
              "测量水位、拍摄芦苇丛，并在黎明和黄昏统计鸟类，到第四天笔记本里已写满"
              "只有现场人员才能做出的小修正。"),
             ("Nora kept the original measurements, Ellis redrew the maps, and Sam recorded"
              " every change in a separate column so the two sets could be compared later.",
              "诺拉保留原始测量，埃利斯重绘地图，山姆把每处变化记录在单独的栏里，"
              "以便之后比较两套数据。"),
             ("The page you are reading is generated in the browser from the survey database,"
              " so the tables below always show the latest count rather than the count printed"
              " on the first morning.",
              "您正在阅读的页面由浏览器根据调查数据库生成，因此下面的表格始终显示最新计数，"
              "而不是第一天早晨打印的数字。"),
             ("Ellis noted that the eastern channel widened by about two metres after the"
              " winter floods, while Nora argued that the change was closer to one and a half"
              " metres once the measurement error was taken into account.",
              "埃利斯指出，冬季洪水后东侧水道宽了约两米，而诺拉认为计入测量误差后更接近一米半。"),
             ("Sam will publish the final tables next month, and all three have agreed that"
              " the raw notes should stay available to anyone who wants to check the work.",
              "山姆将在下个月公布最终表格，三人都同意原始笔记应对任何想核查工作的人开放。"),
         ],
         nav=["Home", "Data", "Methods"],
         footer="East Marsh Survey Group",
         rendered=True,
         names=[
             ("Nora", "诺拉", [], "survey lead name"),
             ("Ellis", "埃利斯", [], "surveyor name"),
             ("Sam", "山姆", [], "recorder name"),
         ]),
    _web(10, "en", "hard", ["mixed_media_table", "high_name_density", "number_unit"],
         "Market Stall Accounts, March",
         [
             ("Market Stall Accounts, March", "三月摊位账目"),
             ("Tomas, Ines and Priya shared a stall for four weekends in March, and their"
              " ledger records 38 crates of oranges, 24 crates of apples and 19 boxes of"
              " tomatoes, with the unsold stock noted in the last column of each row.",
              "托马斯、伊内斯和普里娅在三月的四个周末共用摊位，账本记录了三十八箱橙子、"
              "二十四箱苹果和十九箱番茄，每行最后一栏标注未售出的库存。"),
             ("Tomas counted the crates at opening, Ines kept the cash box, and Priya wrote"
              " the closing totals, so no single person could change a row without the other"
              " two noticing.",
              "托马斯在开摊时清点箱子，伊内斯管理钱箱，普里娅记录收摊合计，"
              "因此没有哪一个人能在另外两人不注意时改动账目。"),
             ("The table below is generated from the same ledger and shows the three totals"
              " side by side, with the photograph of the stall taken on the second weekend.",
              "下表由同一账本生成，并列显示三项合计，并附第二周周末拍摄的摊位照片。"),
             ("Ines noted that the tomato boxes sold faster when placed at the front, while"
              " Tomas argued that the difference was mostly the weather.",
              "伊内斯指出番茄箱放在前面时卖得更快，而托马斯认为差异主要来自天气。"),
             ("Priya will keep the ledger until the end of the season, and all three have"
              " agreed to publish the totals without editing the original rows.",
              "普里娅将保管账本到季末，三人都同意公布合计而不修改原始行。"),
             ("The stall closes at four on Saturdays, and the three of them divide the"
              " unsold stock before leaving, with the amounts written in the same ledger.",
              "摊位周六四点收摊，三人在离开前分掉未售出的货物，数量记在同一本账上。"),
             ("Tomas keeps the scales in a wooden box, and Ines checks them against the"
              " market's own scale at the start of every weekend.",
              "托马斯把秤放在木箱里，伊内斯在每个周末开始时用市场的公秤校准。"),
         ],
         nav=["Home", "Ledger", "Photos"],
         footer="Riverside Market Cooperative",
         figure=True,
         media={
             "table": [
                 [("Item", "品项"), ("Crates", "箱数"), ("Unsold", "未售")],
                 [("Oranges", "橙子"), ("38", "三十八"), ("4", "四")],
                 [("Apples", "苹果"), ("24", "二十四"), ("3", "三")],
                 [("Tomatoes", "番茄"), ("19", "十九"), ("2", "二")],
             ],
             "items": [
                 ("Opening count", "开摊清点"),
                 ("Closing totals", "收摊合计"),
             ],
             "figure": ("Tomas, Ines and Priya at the stall, second weekend",
                        "第二周周末，托马斯、伊内斯和普里娅在摊位前"),
         },
         names=[
             ("Tomas", "托马斯", [], "stall holder name"),
             ("Ines", "伊内斯", [], "stall holder name"),
             ("Priya", "普里娅", [], "stall holder name"),
         ]),
]
