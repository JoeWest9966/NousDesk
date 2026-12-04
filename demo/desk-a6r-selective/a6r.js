/* ══════════════════════════════════════════════════════════════════════════
   Desk-A6R（#92）· 挑选式上下文管理 —— 十方案交互 demo 的全部脚本。

   一句话：**灰 = 模型已经不看这条**。两种灰因分开（#94）：
     · Excluded —— 条目级排除，`POST …/context/exclusions` 的 restore 能回来；
     · Reset    —— 在 `context.startEntryId` 之前，只能 fork / 往回翻，不是 restore。
   连续、同成因的灰轮**合并成一条带**；中间夹非灰轮或换成因就换段。
   引擎投影（contextExcluded / contextExcludedBy）是唯一真相，demo 不存第二份排除表。

   引擎语义照 `wire.md` 的 `POST /v1/sessions/:id/context/exclusions` 节：
     200 / 400（目标非法、工具组半选 + gaps）/ 404 / 409（忙时**不排队**）/
     幂等重放原样返回第一次回执 / `entryId: 0` = 没有任何状态变化。
   reset 照 Desk wire.md：忙时 `status:"queued"`（工具轮边界落地），不是 409。

   浏览器里跑引擎自检：preview.html?selftest=1
   ══════════════════════════════════════════════════════════════════════════ */
(function () {
'use strict';

/*__ENGINE_START__*/
/* ───────────────────────── 假数据（形状贴 #94 投影 / #167 端点） ───────────────────────── */
const DATA = {
  session: { title: 'Agent 对齐周会', model: 'anthropic/claude-sonnet-4.5', contract: 1, engine: '0.9.4' },
  sessions: [
    { av: 'A', color: '#7ba7d7', name: 'Agent 对齐周会', prev: '正在核对上下文排除入口', time: '14:26', badge: 3, pin: true, cur: true },
    { av: 'D', color: '#c9a227', name: 'Desk-A6R · 挑选式上下文', prev: '目录灰段合并 + 入口', time: '14:02', badge: 2 },
    { av: '#', color: '#6b8e6f', name: '#94 投影消费', prev: 'restore 后两视图一致', time: '13:10' },
    { av: 'j', color: '#9a7fb0', name: 'j1900 部署清单', prev: 'check-desk 的 12 条 pin', time: '12:44' },
    { av: 'w', color: '#5e93c9', name: 'wire.md · 合同外调用', prev: '正文没写、客户端在用', time: '昨天' },
    { av: '坑', color: '#b08a7f', name: '坑.md: 审计帧无投影字段', prev: '重连快照才是权威面', time: '11-18' }
  ],
  initialExcluded: [32, 36, 37, 40, 41],
  reset: { id: 20, handoff: '接着做挑选式上下文：先看投影口径，再看目录合并。', auto: false, at: '昨天 15:31' },
  audits: [
    { id: 50, kind: 'context-edit', action: 'exclude', targets: [36, 37, 40, 41], requestId: 'ctx-8f21', at: '今天 11:12' },
    { id: 51, kind: 'context-edit', action: 'exclude', targets: [32], requestId: 'ctx-9a04', at: '今天 11:38' }
  ],
  rounds: [
    {
      no: 1, day: '昨天', time: '15:02', title: '上下文排除的灰态别自己存表',
      entries: [
        { id: 3, kind: 'user', tok: 168, text: '上下文排除的灰态别自己存表 —— 先确认投影读法：contextExcluded / contextExcludedBy 到底谁说了算？' },
        { id: 4, kind: 'assistant', tok: 612, text: '读了 #94：这两个键是唯一真相，同一 target 多条 edit 走 latest-wins；restore 后回 false / null。客户端不存第二份排除表，重连快照整份盖掉。' }
      ]
    },
    {
      no: 2, day: '昨天', time: '15:10', title: '连续几轮都被排除，合并成一条还是各画一条',
      entries: [
        { id: 6, kind: 'user', tok: 142, text: '目录列里连续几轮都被排除，合并成一条还是各画一条？' },
        { id: 7, kind: 'assistant', tok: 540, text: '相邻、同成因就合并成一条带；reset 与 Excluded 两种成因分开，中间夹非灰轮就换段。部分排除不算整轮灰，只标「N 条已排除」。' }
      ]
    },
    {
      no: 3, day: '今天', time: '09:41', title: '把挑选式上下文的入口接上：单删、勾选、批量',
      entries: [
        { id: 21, kind: 'user', tok: 176, text: '把挑选式上下文的入口接上：单删、勾选、批量 —— 一个动作只留一个入口。' },
        { id: 22, kind: 'assistant', tok: 704, text: '入口定在目录列：单条走行内 ⊘，批量进勾选模式，底部一条汇总条。聊天区只做灰态回显和 restore，不再多一个删除入口。' }
      ]
    },
    {
      no: 4, day: '今天', time: '10:07', title: '先跑一遍负向哨兵，确认 toolCall 组不能只选一半',
      entries: [
        { id: 26, kind: 'user', tok: 158, text: '先跑一遍负向哨兵，顺便确认 toolCall 组不能只选一半。' },
        { id: 27, kind: 'assistant', tok: 288, text: '正在跑 context_exclusions 的 400 分支。', toolCall: 'call-7', toolName: 'bash' },
        { id: 28, kind: 'tool', tok: 128, text: 'exit 0 · 12 passed; 1 skipped\n400 gaps → [{callId:"call-7", selectedEntryId:27, missingEntryId:28}]', toolCallId: 'call-7', toolName: 'bash' }
      ]
    },
    {
      no: 5, day: '今天', time: '10:32', title: '忙的时候点排除会排队吗',
      entries: [
        { id: 31, kind: 'user', tok: 132, text: '忙的时候点排除会排队吗？' },
        { id: 32, kind: 'assistant', tok: 632, text: '不会：context edit 忙时直接 409，不排队。排队是 POST /messages 的 whenBusy；排除改的是下一轮取材，轮到一半改只会让人看不懂这一轮的答案。' }
      ]
    },
    {
      no: 6, day: '今天', time: '11:05', title: 'restore 之后顺序会变吗',
      entries: [
        { id: 36, kind: 'user', tok: 118, text: 'restore 之后顺序会变吗？' },
        { id: 37, kind: 'assistant', tok: 486, text: '不挪：条目还在原位，只翻投影布尔；目录顺序不动，也不新增第二个边界概念。' }
      ]
    },
    {
      no: 7, day: '今天', time: '11:20', title: '导出「仅未排除条目」会把 reset 之前的也滤掉吗',
      entries: [
        { id: 40, kind: 'user', tok: 148, text: '导出「仅未排除条目」会把 reset 之前的也滤掉吗？' },
        { id: 41, kind: 'assistant', tok: 588, text: '不会：Active 只按条目级排除，所以视图叫「仅未排除条目」而不是「仅有效上下文」；reset 归目录灰段，两件事不混称。完整历史仍然一条不丢，只加「已排除」标注。' }
      ]
    },
    {
      no: 8, day: '今天', time: '14:26', title: '现在跑着，我点排除会怎样',
      entries: [
        { id: 44, kind: 'user', tok: 120, text: '现在跑着，我点排除会怎样？' },
        { id: 45, kind: 'assistant', tok: 512, text: '会话正忙 → 409；不排队，等这一轮跑完再发。要反悔就重发 —— requestId 还能判重。' }
      ]
    }
  ],
  toolGroups: [{ callId: 'call-7', entries: [27, 28] }]
};

/* 扁平的 entry 索引（id → entry），只在内存里，不是第二份排除表 */
const ENTRY = {};
DATA.rounds.forEach(r => r.entries.forEach(e => { ENTRY[e.id] = e; }));

const REQ_SEQ = { n: 1 };
function newRequestId(st) {
  // 与 #167 的 requestId 同一个名字空间：demo 里只在会话内递增，不跨场景共享
  const n = (st.nextId + REQ_SEQ.n++).toString(16).padStart(4, '0');
  return 'ctx-' + n;
}
function bodyJson(body) { return JSON.stringify(body); }

/* ───────────────────────── 引擎（纯函数，自检直接调） ───────────────────────── */
const Engine = {
  freshState() {
    const st = {
      cap: true,            // capabilities.agent.features.contextExclusions
      busy: false,          // pi.live.run 非 null
      contextStart: DATA.reset.id,
      excluded: new Set(DATA.initialExcluded),
      excludedBy: new Map(),
      audits: DATA.audits.map(a => ({ ...a, targets: a.targets.slice() })),
      nextId: 60,
      seen: new Map(),      // requestId → 第一次的成功回执（幂等）
      last: null,           // 最近一次回执（UI 显示引擎原文）
      queuedReset: null,    // 忙时 reset：等工具轮边界
      toast: null,
      auditShown: true,
      // ── 每场景各自再叠自己的选择态（UI 层不参与灰态判定）──
      sel: new Set(),       // 选中的 entry id
      openBands: new Set(),
      expanded: new Set(),  // 展开过的灰带 / 封存堆
      multi: false,
      range: null,
      rangeMode: false,
      tray: new Set(),
      panelOpen: false,
      palette: { open: false, q: '', focus: false },
      drawer: false,
      split: false,
      chatFrom: 4,
      toolOpen: false,
      focusBand: null
    };
    // 初始两条审计的回执：latest-wins，目标都指向决定它的那条审计
    DATA.initialExcluded.forEach(id => {
      const a = DATA.audits.find(x => x.targets.includes(id));
      if (a) st.excludedBy.set(id, a.id);
    });
    st.last = {
      ok: true, verb: 'exclude',
      http: 200,
      body: { requestId: 'ctx-8f21', status: 'done', entryId: 50, entryIds: [36, 37, 40, 41] },
      note: '上一批：4 条 → 一条审计 entry（重放同一 requestId 不新增）',
      verb: 'exclude'
    };
    return st;
  },

  /* 派生：每轮 / 每条的三样灰态事实（#94 的 NavRound 形状） */
  derive(st) {
    const rounds = DATA.rounds.map(r => {
      const entries = r.entries.map(e => {
        // 起点之前的条目优先算 Reset：reset / compaction 共用一个下界
        const cause = e.id < st.contextStart ? 'reset' : (st.excluded.has(e.id) ? 'excluded' : null);
        return { ...e, cause, by: st.excludedBy.get(e.id) || null, excluded: cause === 'excluded' };
      });
      const causes = entries.map(e => e.cause);
      const graySet = new Set(causes.filter(Boolean));
      const allGray = causes.length > 0 && causes.every(c => c !== null) && graySet.size === 1;
      const excludedCount = entries.filter(e => e.cause === 'excluded').length;
      const inCtx = entries.filter(e => !e.cause);
      return {
        ...r, entries,
        gray: allGray ? causes[0] : null,
        mixed: graySet.size > 1,
        excludedCount,
        inCtx: inCtx.length,
        tok: inCtx.reduce((s, e) => s + e.tok, 0),
        totalTok: entries.reduce((s, e) => s + e.tok, 0)
      };
    });
    // 连续、同成因的灰轮共用一个段号；中间夹非灰轮或换成因就换段
    let seg = -1, last = null;
    rounds.forEach(r => {
      if (r.gray) {
        if (last && last.cause === r.gray) r.segment = last.seg;
        else { seg += 1; r.segment = seg; }
        last = { cause: r.gray, seg: r.segment };
      } else { r.segment = null; last = null; }
    });
    return rounds;
  },

  /* 灰带：同一段号的连续轮 = 一条带（UI 只画一条，不画 N 块） */
  bands(rounds) {
    const out = [];
    let cur = null;
    rounds.forEach(r => {
      if (r.segment !== null) {
        if (cur && cur.seg === r.segment) cur.rounds.push(r);
        else { cur = { seg: r.segment, cause: r.gray, rounds: [r] }; out.push(cur); }
      } else cur = null;
    });
    return out;
  },

  /* 边界位置：每个 pi.reset 落在「第一条 id > 它的轮」之前 */
  boundaries(st, rounds) {
    const resets = st.audits.filter(a => a.kind === 'reset').slice().sort((a, b) => a.id - b.id);
    return resets.map(a => {
      const idx = rounds.findIndex(r => Math.min(...r.entries.map(e => e.id)) > a.id);
      return { ...a, index: idx < 0 ? rounds.length : idx };
    });
  },

  stats(st) {
    const rounds = this.derive(st);
    const entries = rounds.flatMap(r => r.entries);
    const ctx = entries.filter(e => !e.cause);
    const bands = this.bands(rounds);
    return {
      rounds, entries, bands,
      ctxCount: ctx.length,
      ctxRounds: rounds.filter(r => r.inCtx > 0).length,
      tokens: ctx.reduce((s, e) => s + e.tok, 0),
      allTokens: entries.reduce((s, e) => s + e.tok, 0),
      excludedCount: entries.filter(e => e.cause === 'excluded').length,
      resetCount: entries.filter(e => e.cause === 'reset').length,
      excludedRounds: rounds.filter(r => r.gray === 'excluded').length,
      resetRounds: rounds.filter(r => r.gray === 'reset').length,
      partialCount: rounds.filter(r => !r.gray && r.excludedCount > 0).length,
      boundaries: this.boundaries(st, rounds)
    };
  },

  _fail(st, http, error, key, extra) {
    const body = Object.assign({ error }, extra || {});
    const res = { ok: false, http, key, body, note: http === 409 ? '不排队：与 POST /messages 的 whenBusy=queue 不是同一套' : '' };
    if (extra && extra.gaps) res.gaps = extra.gaps;
    st.last = res;
    return res;
  },

  _normalize(st, ids) {
    return [...new Set((ids || []).filter(n => typeof n === 'number'))].sort((a, b) => a - b);
  },

  _targets(st, ids) {
    const bad = ids.filter(id => !ENTRY[id] || (ENTRY[id].kind !== 'user' && ENTRY[id].kind !== 'assistant' && ENTRY[id].kind !== 'tool'));
    return bad;
  },

  _gap(st, ids) {
    for (const g of DATA.toolGroups) {
      const hit = ids.filter(id => g.entries.includes(id));
      if (hit.length > 0 && hit.length < g.entries.length) {
        const missing = g.entries.filter(id => !hit.includes(id));
        return {
          error: '工具调用组只选了一半：assistant 的 toolCall.id 与 pi.tool-result 的 toolCallId 必须同批同态',
          gaps: hit.map((id, i) => ({ callId: g.callId, selectedEntryId: id, missingEntryId: missing[0] }))
        };
      }
    }
    return null;
  },

  /* POST /v1/sessions/:id/context/exclusions  action=exclude */
  exclude(st, ids, requestId) {
    const key = requestId || newRequestId(st);
    if (st.seen.has(key)) {
      const first = st.seen.get(key);
      st.last = { ...first, replay: true, note: '同一 requestId 重放：原样返回第一次的回执，不新增 entry' };
      return st.last;
    }
    if (!st.cap) return this._fail(st, 'disabled', '服务端未声明这个功能（agent.features.contextExclusions=false）');
    if (st.busy) return this._fail(st, 409, '会话正忙：这一轮跑完再发', key);
    const norm = this._normalize(st, ids);
    if (!norm.length) return this._fail(st, 400, 'entryIds 必填、非空', key);
    const bad = this._targets(st, norm);
    if (bad.length) return this._fail(st, 400, '目标不合法：' + bad.join(', ') + ' 不是可排除的正文条目（边界 / 审计 / 目录不在此列）', key);
    const gap = this._gap(st, norm);
    if (gap) return this._fail(st, 400, gap.error, key, { gaps: gap.gaps });
    const fresh = norm.filter(id => !st.excluded.has(id));
    if (!fresh.length) {
      const res = {
        ok: true, http: 200, key, replay: false,
        body: { requestId: key, status: 'done', entryId: 0, entryIds: norm },
        note: '没有任何状态变化（全在排除里）→ 不铸 entry，只有幂等锚更新'
      };
      st.seen.set(key, res);
      st.last = res;
      return res;
    }
    const auditId = st.nextId++;
    st.audits.push({ id: auditId, kind: 'context-edit', action: 'exclude', targets: norm, requestId: key, at: nowLabel() });
    fresh.forEach(id => { st.excluded.add(id); st.excludedBy.set(id, auditId); });
    const res = {
      ok: true, http: 200, key,
      body: { requestId: key, status: 'done', entryId: auditId, entryIds: norm },
      note: '一次请求 = 一次提交：' + fresh.length + ' 条落进同一条审计 #' + auditId + '（批量全成或全不成）'
    };
    st.seen.set(key, res);
    st.last = res;
    return res;
  },

  /* action=restore（线上 action 值；审计 entry 里是 replace） */
  restore(st, ids, requestId) {
    const key = requestId || newRequestId(st);
    if (st.seen.has(key)) {
      const first = st.seen.get(key);
      st.last = { ...first, replay: true, note: '同一 requestId 重放：原样返回第一次的回执，不新增 entry' };
      return st.last;
    }
    if (!st.cap) return this._fail(st, 'disabled', '服务端未声明这个功能（agent.features.contextExclusions=false）');
    if (st.busy) return this._fail(st, 409, '会话正忙：这一轮跑完再发', key);
    const norm = this._normalize(st, ids);
    if (!norm.length) return this._fail(st, 400, 'entryIds 必填、非空', key);
    const bad = this._targets(st, norm);
    if (bad.length) return this._fail(st, 400, '目标不合法：' + bad.join(', '), key);
    const gap = this._gap(st, norm);
    if (gap) return this._fail(st, 400, gap.error, key, { gaps: gap.gaps });
    const notEx = norm.filter(id => !st.excluded.has(id));
    if (notEx.length) return this._fail(st, 400, 'restore 一个当前没被排除的目标（#' + notEx[0] + '）', key);
    const auditId = st.nextId++;
    st.audits.push({ id: auditId, kind: 'context-edit', action: 'restore', targets: norm, requestId: key, at: nowLabel() });
    norm.forEach(id => { st.excluded.delete(id); st.excludedBy.delete(id); });
    const res = {
      ok: true, http: 200, key,
      body: { requestId: key, status: 'done', entryId: auditId, entryIds: norm },
      note: 'restore ' + norm.length + ' 条 · 审计 #' + auditId + ' · 条目在原位，顺序不动'
    };
    st.seen.set(key, res);
    st.last = res;
    return res;
  },

  /* POST /v1/sessions/:id/reset —— 忙时排队（工具轮边界落地），不是 409 */
  reset(st, opts) {
    const o = opts || {};
    if (st.busy && !o.auto) {
      st.queuedReset = { handoff: o.handoff || null, auto: false };
      const res = {
        ok: true, queued: true, http: 202, key: 'sub-reset',
        body: { submissionId: 'sub-reset', entryId: null, status: 'queued' },
        note: '忙时排队：当前工具轮结束后落地；本轮以 reset 结算（不是模型故障）'
      };
      st.last = res;
      return res;
    }
    const id = st.nextId++;
    st.audits.push({ id, kind: 'reset', handoff: o.handoff || null, auto: !!o.auto, at: nowLabel() });
    st.contextStart = id;
    st.queuedReset = null;
    const res = {
      ok: true, http: 200, key: 'sub-reset',
      body: { submissionId: 'sub-reset', entryId: id, status: 'done' },
      note: o.auto
        ? 'pi.reset #' + id + ' · 由工具交接触发；run 继续，下一次模型请求进新上下文'
        : 'pi.reset #' + id + ' · 新上下文从这条起；旧 entry 全保留，可查看 / fork / 导出'
    };
    st.last = res;
    return res;
  },

  /* 工具轮边界到了：排队中的 reset 落地，当前 run 以 reset 结算 */
  flushQueuedReset(st) {
    if (!st.queuedReset) return null;
    const q = st.queuedReset;
    st.busy = false;
    st.queuedReset = null;
    const res = this.reset(st, { handoff: q.handoff, auto: false });
    res.http = 200;
    res.body = { ...res.body, status: 'done' };
    res.note = '已落地（工具轮结束）· 本轮以 reset 结算，不是模型故障';
    st.last = res;
    return res;
  },

};

function nowLabel() {
  const d = new Date();
  return '今天 ' + String(d.getHours()).padStart(2, '0') + ':' + String(d.getMinutes()).padStart(2, '0');
}
/*__ENGINE_END__*/

/* ═════════════════════════ 公共小件 / 四栏骨架 ═════════════════════════ */
const I = (n, cls) => '<svg class="' + (cls || 'i') + '"><use href="#i-' + n + '"/></svg>';
const esc = s => String(s == null ? '' : s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const fmtTok = n => n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, '') + 'k' : String(n);
const roundByNo = no => DATA.rounds.find(r => r.no === no);
const roundEntries = no => roundByNo(no).entries.map(e => e.id);
const entryRound = id => DATA.rounds.find(r => r.entries.some(e => e.id === id));

function rail() {
  return '<div class="rail">' +
    '<div class="av">J</div>' +
    '<div class="ic" aria-current="true" title="会话">' + I('chat') + '<i class="rdot"></i></div>' +
    '<div class="ic" title="模板">' + I('folder') + '</div>' +
    '<div class="ic" title="扩展">' + I('grid') + '</div>' +
    '<div class="ic" title="数据">' + I('stack') + '</div>' +
    '<div class="split"></div>' +
    '<div class="ic" title="信息">' + I('info') + '</div>' +
    '<div class="ic foot" title="设置">' + I('gear') + '</div>' +
    '</div>';
}

function sessionList(st, s) {
  return '<div class="list">' +
    '<div class="list-h"><div class="search">' + I('search', 'i sm') + '<span>搜索</span></div>' +
    '<div class="plus">' + I('plus', 'i sm') + '</div></div>' +
    '<div class="lrows">' + DATA.sessions.map(sess =>
      '<div class="lrow"' + (sess.cur ? ' aria-current="true"' : '') + '>' +
      '<div class="av" style="background:' + sess.color + '">' + esc(sess.av) + '</div>' +
      '<div class="txt"><div class="nm">' + (sess.pin ? '<span class="pin">' + I('pin', 'i xs') + '</span>' : '') +
      '<span>' + esc(sess.name) + '</span></div>' +
      '<div class="pv"><span class="pvt">' + esc(sess.prev) + '</span></div></div>' +
      '<div class="mt"><span>' + esc(sess.time) + '</span>' + (sess.badge ? '<span class="badge">' + sess.badge + '</span>' : '') + '</div>' +
      '</div>').join('') + '</div>' +
    '<div class="list-f"><span>6 个会话</span><span>置顶 1</span></div>' +
    '</div>';
}

function titlebar(def, st, s) {
  return '<div class="tb"><span class="brand">NousDesk</span>' +
    '<span class="sess">' + I('chat', 'i sm') + esc(DATA.session.title) + '</span>' +
    '<span class="grow"></span>' +
    '<span class="hbtn" style="height:22px;font-size:10px">contract ' + DATA.session.contract + ' · engine ' + DATA.session.engine + '</span>' +
    '<span class="wbtns"><span>—</span><span>□</span><span class="x">×</span></span></div>';
}

/* ───────── 目录列 ───────── */
const CAUSE = {
  excluded: { icon: '⊘', label: '已排除 · 模型不看（可 restore）', short: '已排除' },
  reset: { icon: '◫', label: '在 reset 边界之前（不是排除，不可 restore）', short: 'reset 之前' }
};

function navBoundary(b) {
  return '<div class="nav-boundary"><b>新上下文</b><span class="mono">pi.reset #' + b.id + '</span>' +
    (b.auto ? '<span class="mono" style="color:var(--accent-fg)">工具 handoff</span>' : '') + '</div>';
}

function navPre(r, st, def) {
  const k = def.key;
  if (k === 's01' && st.multi) {
    const all = r.entries.every(e => st.sel.has(e.id));
    return '<button class="selbox" role="checkbox" aria-checked="' + all + '" data-act="select-round" data-no="' + r.no + '">✓</button>';
  }
  if (k === 's03') {
    const off = r.gray !== null;
   	// reset 段的条目不能被 restore；眼睛只对「条目级排除」有效
    const dis = r.gray === 'reset';
    const dis2 = dis || !st.cap;
    return '<button class="eye ' + (off ? 'off' : '') + '" data-act="round-toggle" data-no="' + r.no + '"' +
      (dis2 ? ' disabled title="' + (dis ? 'reset 边界之前：没有可恢复的条目' : '服务端未声明这个功能') + '"' : '') + ' title="' + (off ? '点一下放回上下文' : '点一下移出上下文') + '">' + I('eye', 'i sm') + '</button>';
  }
  if (k === 's05' && st.rangeMode) {
    return '<span class="seq">' + (st.range && (st.range.a === r.no || st.range.b === r.no) ? '⌖' : '') + '</span>';
  }
  if (k === 's06' || k === 's09') {
    const all = r.entries.every(e => st.sel.has(e.id));
    return '<button class="selbox" role="checkbox" aria-checked="' + all + '" data-act="select-round" data-no="' + r.no + '">✓</button>';
  }
  return '';
}

function navRow(r, st, def, inBand) {
  const rangeOn = def.key === 's05' && st.rangeMode && st.range &&
    r.no >= Math.min(st.range.a, st.range.b) && r.no <= Math.max(st.range.a, st.range.b);
  const isA = rangeOn && st.range && r.no === Math.min(st.range.a, st.range.b);
  const isB = rangeOn && st.range && r.no === Math.max(st.range.a, st.range.b);
  const staged = def.key === 's06' && r.entries.every(e => st.tray.has(e.id));
  const sel = r.entries.every(e => st.sel.has(e.id)) && st.sel.size > 0;
  const cls = ['nav-row'];
  if (r.gray) cls.push('dim');
  if (rangeOn) cls.push('range' + (isA ? ' a' : '') + (isB ? ' b' : ''));
  if (staged) cls.push('staged');
  if (sel) cls.push('sel');
  if (def.key === 's07' && st.palette.open) cls.push('dim');
  const eyeDis = r.gray === 'reset';
  const capDis = st.cap ? '' : ' disabled';
  let quick = '';
  if (def.key === 's01') {
    quick = '<button class="q danger" data-act="exclude-round" data-no="' + r.no + '"' + capDis + ' title="排除这一轮（整轮灰）">⊘</button>';
  } else if (def.key === 's03') {
    quick = '<!-- 眼睛常驻，无 hover 动作 -->';
  } else if (def.key === 's05') {
    quick = st.rangeMode ? '' : '<button class="q danger" data-act="exclude-round" data-no="' + r.no + '"' + capDis + ' title="只排除这一轮">⊘</button>';
  } else if (def.key === 's06') {
    const inTray = r.entries.every(e => st.tray.has(e.id));
    quick = '<button class="q ' + (inTray ? '' : 'danger') + '" data-act="tray-add" data-no="' + r.no + '" title="' + (inTray ? '从托盘移除' : '放进托盘（先不提交）') + '">' + (inTray ? '−' : '＋') + '</button>';
  } else if (def.key === 's07') {
    quick = '<button class="q danger" data-act="exclude-round" data-no="' + r.no + '"' + capDis + ' title="鼠标单条：直接排除">⊘</button>';
  } else if (def.key === 's08') {
    quick = inBand ? '<button class="q danger" data-act="exclude-round" data-no="' + r.no + '"' + capDis + ' title="只排除这一轮">⊘</button>' : '';
  } else if (def.key === 's10') {
    quick = '<button class="q danger" data-act="exclude-round" data-no="' + r.no + '"' + capDis + ' title="排除这一轮">⊘</button>' +
      (r.gray === 'excluded' ? '<button class="q" data-act="open-drawer" title="在收件箱里看">↗</button>' : '');
  }
  const exb = (!r.gray && r.excludedCount > 0)
    ? '<span class="exb" title="部分排除：这一轮还有正文在上下文里">∅ ' + r.excludedCount + ' 条</span>' : '';
  const marks = (r.tools ? '<span class="nav-mark">' + r.tools + '</span>' : '') +
    (r.codes ? '<span class="nav-mark">{}</span>' : '') +
    (r.entries.some(e => e.toolCall || e.toolCallId) ? '<span class="nav-mark">call-7</span>' : '');
  return '<div class="' + cls.join(' ') + '" data-act="nav-row" data-no="' + r.no + '" data-scene="' + def.key + '">' +
    navPre(r, st, def) +
    '<span class="no">' + r.no + '</span><span class="tx">' + esc(r.title) + '</span>' + marks + exb +
    '<span class="quick">' + quick + '</span></div>';
}

function bandHtml(b, st, def) {
  const open = st.expanded.has('band:' + b.seg) || ((def.key === 's05' && st.rangeMode) || def.key === 's03');
  const rangeHit = def.key === 's05' && st.rangeMode && st.range &&
    b.rounds.some(r => r.no >= Math.min(st.range.a, st.range.b || st.range.a) && r.no <= Math.max(st.range.a, st.range.b || st.range.a));
  const rangeCount = rangeHit
    ? b.rounds.filter(r => r.no >= Math.min(st.range.a, st.range.b || st.range.a) && r.no <= Math.max(st.range.a, st.range.b || st.range.a)).length
    : 0;
  const c = CAUSE[b.cause];
  const first = b.rounds[0], last = b.rounds[b.rounds.length - 1];
  const ids = b.rounds.flatMap(r => r.entries.map(e => e.id));
  const restore = b.cause === 'excluded'
    ? '<button class="btn mini" data-act="restore-band" data-seg="' + b.seg + '"' + (st.cap ? '' : ' disabled') + ' title="整段恢复（' + ids.length + ' 条）">恢复整段</button>'
    : '<button class="btn mini ghost" data-act="jump-boundary" data-id="' + (last.entries[last.entries.length - 1].id) + '" title="展开聊天区里的边界">看边界</button>';
  const rows = open ? b.rounds.map(r => navRow(r, st, def, true)).join('') : '';
  return '<div class="nav-band c-' + b.cause + (open ? '' : ' folded') + (rangeHit ? ' range' : '') + '" data-band="' + b.seg + '">' +
    '<div class="nav-band-h" data-act="band-toggle" data-seg="' + b.seg + '">' +
    '<span class="cv">' + (open ? '▾' : '▸') + '</span>' +
    '<i class="bi" title="' + esc(c.label) + '">' + c.icon + '</i>' +
    '<div class="bh-main">' +
    '<div class="bh-l1"><b>' + b.rounds.length + ' 轮</b><span class="n">' + first.no + '–' + last.no + ' · ' + ids.length + ' 条</span></div>' +
    '<div class="bh-l2"><span class="cause" title="' + esc(c.label) + '">' +
    (rangeHit ? '已选 ' + rangeCount + ' 轮 · ' + c.short : c.short) + '</span>' +
    '<span class="acts">' + restore + '</span></div></div></div>' +
    '<div class="nav-band-b">' + rows + '</div></div>';
}

function stackHtml(b, st, def) {
  const open = st.expanded.has('stack:' + b.seg);
  const c = CAUSE[b.cause];
  const first = b.rounds[0], last = b.rounds[b.rounds.length - 1];
  const ids = b.rounds.flatMap(r => r.entries.map(e => e.id));
  const selAll = ids.every(id => st.sel.has(id));
  const act = b.cause === 'excluded'
    ? '<button class="act" data-act="restore-band" data-seg="' + b.seg + '"' + (st.cap ? '' : ' disabled') + '>恢复整堆</button>'
    : '<button class="act" data-act="jump-boundary" data-id="' + (last.entries[last.entries.length - 1].id) + '">看边界</button>';
  return '<div class="stack c-' + b.cause + (open ? ' open' : '') + '">' +
    '<div class="stack-h" data-act="stack-toggle" data-seg="' + b.seg + '">' +
    '<span class="cv">' + (open ? '▾' : '▸') + '</span><i class="bi">' + c.icon + '</i>' +
    '<div class="sh-main"><div class="sh-l1"><b>' + b.rounds.length + ' 轮 · ' + (b.cause === 'reset' ? 'reset 之前' : '已排除') + '</b>' +
    '<span class="meta">' + first.time + '–' + last.time + '</span></div>' +
    '<div class="sh-l2"><span class="cnt">' + ids.length + ' 条' + (b.cause === 'reset' ? ' · 只能 fork' : ' · 可 restore') + '</span>' + act + '</div></div></div>' +
    '<div class="stack-b">' +
    (b.cause === 'excluded'
      ? '<div class="arc"><button class="selbox" data-act="select-stack" data-seg="' + b.seg + '" aria-checked="' + selAll + '">✓</button>勾整堆 → 底部「恢复所选」</div>'
      : '<div class="arc">◫ 上下文从下面开始 · 只能 fork / 往回翻，没有 restore</div>') +
    b.rounds.map(r => navRow(r, st, def, true)).join('') + '</div></div>';
}

function navDayBlocks(rounds, s) {
  // 按天 + 段号切块；边界标记按全局轮下标插入
  const markers = {};
  s.boundaries.forEach(b => (markers[b.index] = markers[b.index] || []).push(b));
  const days = [];
  rounds.forEach((r, idx) => {
    if (!days.length || days[days.length - 1].day !== r.day) days.push({ day: r.day, items: [] });
    days[days.length - 1].items.push({ r, idx });
  });
  return days.map(d => {
    const blocks = [];
    d.items.forEach(({ r, idx }) => {
      (markers[idx] || []).forEach(b => blocks.push({ type: 'marker', b }));
      const last = blocks[blocks.length - 1];
      if (r.segment !== null) {
        if (last && last.type === 'band' && last.seg === r.segment) last.rounds.push(r);
        else blocks.push({ type: 'band', seg: r.segment, cause: r.gray, rounds: [r] });
      } else blocks.push({ type: 'round', r });
    });
    (markers[rounds.length] || []).forEach(b => {
      if (d.day === days[days.length - 1].day) blocks.push({ type: 'marker', b });
    });
    return { day: d.day, blocks, count: d.items.length };
  });
}

function navList(def, st, s) {
  const groups = navDayBlocks(s.rounds, s);
  let out = '';
  groups.forEach(g => {
    out += '<div class="nav-day"><div class="nav-day-h"><span class="cv">▾</span>' + esc(g.day) +
      '<span class="cnt">' + g.count + '</span></div>';
    g.blocks.forEach((b, i) => {
      if (b.type === 'marker') { out += navBoundary(b.b); return; }
      if (b.type === 'band') {
        out += (def.key === 's08') ? stackHtml(b, st, def) : bandHtml(b, st, def);
        const next = g.blocks[i + 1];
        if (next && next.type === 'band' && next.cause !== b.cause) {
          out += '<div class="nav-split">成因不同 · 不合并</div>';
        }
        return;
      }
      out += navRow(b.r, st, def, false);
    });
    out += '</div>';
  });
  return out;
}

function navHeadExtra(def, st, s) {
  const k = def.key;
  if (k === 's01') {
    return '<button class="btn sm ' + (st.multi ? 'on' : '') + '" data-act="multi-toggle">' + (st.multi ? '勾选中' : '选择') + '</button>';
  }
  if (k === 's05') {
    return '<button class="btn sm ' + (st.rangeMode ? 'on' : '') + '" data-act="range-toggle">' + (st.rangeMode ? '区间中' : '区间') + '</button>';
  }
  if (k === 's08') return '<span class="nfil">按成因分堆</span>';
  if (k === 's10') return '<button class="btn sm" data-act="open-drawer">收件箱 ' + s.excludedCount + '</button>';
  if (k === 's03') return '<span class="nfil">眼睛即时生效</span>';
  return '';
}

function navFoot(def, st, s) {
  const k = def.key;
  if (k === 's01') {
    if (!st.multi) return '<div class="sum">排除 <b>' + s.excludedCount + '</b> · reset 前 <b>' + s.resetCount + '</b><span class="tok">上下文 ' + s.ctxCount + ' 条</span></div>';
    return '<div class="selbar"><span>已选 <b>' + st.sel.size + '</b> 条</span><span class="tok">−' + fmtTok(tokOfSel(st)) + ' tokens</span>' +
      '<span style="flex:1"></span><button class="btn ' + (st.cap && st.sel.size ? 'pri' : '') + '" data-act="sel-exclude" ' + (!st.cap || !st.sel.size ? 'disabled' : '') + '>排除所选</button>' +
      '<button class="btn" data-act="sel-clear">取消</button></div>' +
      (!st.cap ? '<div class="mbtn">入口灰 · <span class="why">服务端未声明这个功能</span></div>' : '');
  }
  if (k === 's05') {
    if (st.range && st.range.a) {
      const a = Math.min(st.range.a, st.range.b || st.range.a), b = Math.max(st.range.a, st.range.b || st.range.a);
      const ids = [];
      for (let no = a; no <= b; no++) ids.push(...roundEntries(no));
      return '<div class="selbar"><span>第 <b>' + a + '–' + b + '</b> 轮 · ' + ids.length + ' 条</span><span class="tok">−' + fmtTok(ids.reduce((t, id) => t + (ENTRY[id].tok || 0), 0)) + ' tokens</span>' +
        '<span style="flex:1"></span><button class="btn ' + (st.cap ? 'pri' : '') + '" data-act="range-apply" ' + (!st.cap ? 'disabled' : '') + '>排除这一段</button>' +
        '<button class="btn" data-act="range-clear">取消</button></div>';
    }
    return '<div class="sum">' + (st.rangeMode ? '点两轮：先起点，再终点' : '单条用行内 ⊘') + '<span class="tok">已排除 ' + s.excludedCount + '</span></div>';
  }
  if (k === 's06') {
    return '<div class="sum">已排除 <b>' + s.excludedCount + '</b> 条 · 托盘 <b>' + st.tray.size + '</b> 条<span class="tok">' + (st.cap ? '提交走一条审计' : '引擎未声明') + '</span></div>';
  }
  if (k === 's08') {
    const selEx = [...st.sel].filter(id => { const e = s.entries.find(x => x.id === id); return e && e.cause === 'excluded'; });
    return (st.sel.size
      ? '<div class="selbar"><span>已选 <b>' + selEx.length + '</b> 条可恢复</span><span style="flex:1"></span>' +
        '<button class="btn ' + (st.cap && selEx.length ? 'pri' : '') + '" data-act="sel-restore" ' + (!st.cap || !selEx.length ? 'disabled' : '') + '>恢复所选</button>' +
        '<button class="btn" data-act="sel-clear">取消</button></div>'
      : '') +
      '<div class="sum">已排除 <b>' + s.excludedCount + '</b> 条 / reset 之前 <b>' + s.resetCount + '</b> 条<span class="tok">' + s.excludedRounds + ' 轮灰</span></div>' +
      '<div class="row"><button class="btn sm" data-act="restore-all-excluded" ' + (!st.excludedCount ? 'disabled' : '') + '>恢复全部已排除</button>' +
      '<button class="btn sm" data-act="reset">重置上下文</button></div>';
  }
  if (k === 's10') {
    return '<div class="sum">灰带在原位置 · 收件箱 <b>' + s.excludedCount + '</b> 条<span class="tok">reset 之前 ' + s.resetCount + ' 条不可 restore</span></div>';
  }
  if (k === 's02' || k === 's07' || k === 's04' || k === 's09') {
    return '<div class="sum">已排除 <b>' + s.excludedCount + '</b> 条 · 在上下文 <b>' + s.ctxCount + '</b> 条<span class="tok">' + fmtTok(s.tokens) + ' tokens</span></div>';
  }
  return '';
}

function tokOfSel(st) {
  let n = 0;
  st.sel.forEach(id => { n += (ENTRY[id] && ENTRY[id].tok) || 0; });
  return n;
}

function navColumn(def, st, s) {
  return '<div class="navcol">' +
    '<div class="nav-head"><span class="t">你问过的</span><span class="c">按天 · ' + s.rounds.length + ' 条</span>' +
    '<span class="grow"></span><div class="nav-extra">' + navHeadExtra(def, st, s) + '</div></div>' +
    '<div class="nav-toggles"><span class="on">跟随正文</span><span>悬停预览</span><span>目录不是清单</span></div>' +
    '<div class="nav-body"><div class="nav-scroll">' + navList(def, st, s) + '</div></div>' +
    '<div class="nav-foot">' + navFoot(def, st, s) + '</div>' +
    '</div>';
}

/* ═════════════════════════ 聊天区 ═════════════════════════ */
function chatHead(def, st, s) {
  const k = def.key;
  let right = '';
  if (k === 's03') {
    right = '<button class="hbtn ' + (st.panelOpen ? 'pill' : '') + '" data-act="panel-toggle" aria-expanded="' + st.panelOpen + '">' + I('eye', 'i sm') + ' 上下文 · ' + s.rounds.length + ' 轮</button>';
  } else if (k === 's07') {
    right = '<button class="hbtn ' + (st.palette.open ? 'pill' : '') + '" data-act="pal-toggle">' + I('search', 'i sm') + ' 上下文面板 <span class="mono" style="font-size:9px;color:var(--faint)">/</span></button>';
  } else if (k === 's10') {
    right = '<button class="hbtn ' + (st.drawer ? 'pill' : '') + '" data-act="open-drawer">' + I('history', 'i sm') + ' 收件箱 ' + s.excludedCount + '</button>';
  } else {
    right = '<button class="hbtn" data-act="more" title="展开更早的轮次（历史抽屉）">' + I('history', 'i sm') + ' 历史 ' + s.rounds.length + '</button>';
  }
  return '<div class="chat-head"><span class="title">' + esc(DATA.session.title) + '</span>' +
    '<span class="brief">#92</span>' +
    '<span class="sub"><span class="mdl">' + DATA.session.model + ' · </span><span class="mono" style="font-family:ui-monospace,monospace;font-size:10px">' +
    (st.busy ? 'pi.live.run' : s.ctxCount + ' 条 · ' + fmtTok(s.tokens)) + '</span></span>' +
    '<span class="grow"></span>' +
    (st.busy ? '<span class="warnpill">● 运行中 · 排除会 409</span>' : '') +
    (st.queuedReset ? '<span class="warnpill">reset 已排队</span>' : '') +
    right + '</div>';
}

function entryActions(e, st, def) {
  if (e.cause === 'reset') return '<button class="q" disabled title="reset 边界之前：只能 fork / 往回翻">◫ 不可 restore</button>';
  if (e.cause === 'excluded') {
    const dis = !st.cap;
    return '<button class="q danger" data-act="restore-entry" data-id="' + e.id + '" ' + (dis ? 'disabled title="服务端未声明这个功能"' : 'title="restore 这一条（另一个请求，审计 #新"') + '>↺ 恢复</button>';
  }
  const dis = !st.cap;
  return '<button class="q danger" data-act="exclude-entry" data-id="' + e.id + '" ' + (dis ? 'disabled title="服务端未声明这个功能"' : 'title="只排除这一条（不进气泡正文）"') + '>⊘ 不看这条</button>';
}

function bubble(e, st, def) {
  const cls = 'bub' + (e.cause ? ' ex' : '');
  let flag = '';
  if (e.cause === 'reset') {
    flag = '<div class="exflag">◫ 在 reset 边界之前 · 模型不看 · <b style="font-weight:500">不可 restore</b></div>';
  } else if (e.cause === 'excluded') {
    flag = '<div class="exflag">⊘ 模型不可见 · 审计 #' + (e.by || '?') +
      '<button class="rs" data-act="restore-entry" data-id="' + e.id + '" ' + (st.cap ? '' : 'disabled') + '>恢复</button></div>';
  }
  const live = st.busy && e.id === 45 && e.kind === 'assistant';
  return '<div class="' + cls + '"><div class="bubtxt">' + esc(e.text).replace(/\n/g, '<br>') +
    (live ? '<span class="cursor"></span>' : '') + '</div>' + flag + '</div>';
}

function rowBlock(e, r, st, def, who) {
  const me = e.kind === 'user';
  const selectable = def.key === 's02' || def.key === 's09';
  const sel = st.sel.has(e.id);
  const chk = selectable
    ? '<button class="selbox chk" role="checkbox" aria-checked="' + sel + '" data-act="select-entry" data-id="' + e.id + '">✓</button>'
    : '';
  const acts = (def.key === 's02')
    ? '<div class="acts">' + entryActions(e, st, def) + '</div>'
    : '';
  return '<div class="row ' + (me ? 'me' : 'them') + (sel ? ' sel' : '') + '" data-entry="' + e.id + '">' +
    '<div class="msgwrap">' + chk +
    '<div class="col">' + bubble(e, st, def) +
    '<div class="meta-line">' + esc(who) + ' · ' + fmtTok(e.tok) + ' tok' + (e.toolCall ? ' · toolCall ' + esc(e.toolCall) : '') + '</div>' +
    acts + '</div></div></div>';
}

function toolCard(r, st) {
  const asst = r.entries.find(e => e.kind === 'assistant' && e.toolCall);
  const tool = r.entries.find(e => e.kind === 'tool');
  if (!asst || !tool) return '';
  const ex = asst.cause && tool.cause;
  const open = st.toolOpen;
  const flag = ex
    ? '<div class="exflag" style="margin:0 0 4px">⊘ 本轮工具组已排除（' + esc(asst.toolCall) + '）· 组内 ' + (asst.cause === 'reset' ? '在 reset 之前，不可 restore' :
      '可整组恢复 <button class="rs" data-act="restore-entry" data-id="' + asst.id + '" ' + (st.cap ? '' : 'disabled') + '>恢复</button>') + '</div>'
    : '';
  return flag + '<div class="toolcard' + (open ? ' open' : '') + (ex ? ' ex' : '') + '">' +
    '<section class="agg"><div class="agg-h"><b>本轮执行</b><span class="sub">' + esc(asst.toolCall) + ' · ' + esc(asst.toolName || 'tool') + ' · 1 次调用</span>' +
    '<button class="xbtn" data-act="tool-open">' + (open ? '▾ 折叠成聚合卡' : '展开全部调用 ›') + '</button></div>' +
    '<div class="legend"><span><i style="background:var(--ok)"></i>✓ 1 完成</span><span><i style="background:var(--dim,#b9b9b9)"></i>1 次调用</span>' +
    '<span style="margin-left:auto;font-family:ui-monospace,monospace">tool-result #' + tool.id + '</span></div>' +
    '<div class="chips"><span class="chip done"><i></i>' + esc(asst.toolName || 'bash') + ' <em style="font-style:normal;color:var(--faint)">exit 0</em></span>' +
    '<span class="chip sub">callId ' + esc(tool.toolCallId) + '</span></div></section>' +
    '<div class="tlwrap"><div class="v12bar"><span class="sq"></span><b>#81 · 12</b><span>聚合卡 → 时间轴（左侧刻度）</span>' +
    '<button class="vbtn" data-act="tool-open">▾ 折叠成聚合卡</button></div>' +
    '<div class="tl"><div class="tl-line"></div><div class="tl-item"><div class="tl-time">14:08:12</div><div class="tl-dot done"></div>' +
    '<div class="plate done"><div class="strip">DONE</div><div class="p-main"><div class="p-h"><b>' + esc(asst.toolName || 'bash') + '</b><span class="tt">shell</span><span class="ci">' + esc(asst.toolCall) + '</span></div>' +
    '<div class="p-args">cargo test -p nous-engine context_exclusions</div>' +
    '<pre class="p-out">' + esc(tool.text) + '</pre></div>' +
    '<div class="p-read"><div><span>CALL</span><em>' + esc(asst.toolCall) + '</em></div><div><span>ENTRY</span><em>#' + tool.id + '</em></div></div></div></div></div></div>' +
    '</div>';
}

function auditsForRound(r, st) {
  const ids = r.entries.map(e => e.id);
  return st.audits.filter(a => a.kind === 'context-edit' && a.targets.length &&
    a.targets.every(id => ids.includes(id)));
}

function auditLine(a) {
  return '<div class="auditline"><b>pi.context-edit #' + a.id + '</b>' +
    '<span>' + (a.action === 'exclude' ? 'omit' : 'replace') + ' · ' + a.targets.join(',') + '</span>' +
    '<span class="n">requestId ' + esc(a.requestId) + ' · ' + esc(a.at) + '</span></div>';
}

function boundaryHtml(b) {
  return '<div class="boundary ' + (b.auto ? 'hand' : '') + '"><span class="ln"></span>' +
    '<div class="mid"><span class="t"><b>新上下文</b>' +
    '<span class="tag">pi.reset #' + b.id + (b.auto ? ' · 工具 handoff' : '') + '</span></span>' +
    (b.handoff ? '<span class="ho">「' + esc(b.handoff) + '」</span>' : '<span class="ho">从零开始（没有交接说明）</span>') +
    '</div><span class="ln"></span></div>';
}

function msgs(def, st, s) {
  const rounds = s.rounds;
  const markers = {};
  s.boundaries.forEach(b => (markers[b.index] = markers[b.index] || []).push(b));
  let out = '';
  if (st.chatFrom > 0) {
    const hidden = rounds.slice(0, st.chatFrom);
    const hiddenSegs = new Set(hidden.filter(r => r.segment !== null).map(r => r.segment)).size;
    out += '<div class="morebar2" data-act="more"><span>更早的 <b>' + st.chatFrom + ' 轮</b>（' +
      (hiddenSegs ? hiddenSegs + ' 段灰 · ' : '') + '折叠在历史里）</span><span class="g">展开 ⌄</span></div>';
  }
  const placed = new Set();
  for (let i = 0; i < rounds.length; i++) {
    (markers[i] || []).forEach(b => { out += boundaryHtml(b); });
    if (i < st.chatFrom) continue;
    const r = rounds[i];
    // 当日分隔：轻标一次，不抢目录的按天分组
    if (i === st.chatFrom) {
      const vis = rounds.slice(st.chatFrom).flatMap(x => x.entries);
      const vc = vis.filter(e => !e.cause);
      out += '<div class="meta-line" style="margin:2px 0 0">' + esc(r.day) + ' · ' + vis.length + ' 条（' +
        vc.length + ' 条在上下文 · ' + fmtTok(vc.reduce((a, e) => a + e.tok, 0)) + ' tok）</div>';
    }
    const user = r.entries.find(e => e.kind === 'user');
    if (user) out += rowBlock(user, r, st, def, '我');
    r.entries.filter(e => e.kind === 'assistant' && !e.toolCall).forEach(e => {
      const live = st.busy && r.no === 8 && e.kind === 'assistant';
      out += rowBlock(e, r, st, def, 'Agent');
      if (live) out += ''; // cursor 由 bubble 内嵌
    });
    const asstTool = r.entries.find(e => e.kind === 'assistant' && e.toolCall);
    if (asstTool) {
      out += rowBlock(asstTool, r, st, def, 'Agent');
      out += toolCard(r, st);
    }
    if (st.auditShown) auditsForRound(r, st).forEach(a => { placed.add(a.id); out += auditLine(a); });
  }
  // 跨轮的审计：落在它发生的顺序上（在尾部边界之前）
  if (st.auditShown) st.audits.filter(a => a.kind === 'context-edit' && !placed.has(a.id)).forEach(a => { out += auditLine(a); });
  (markers[rounds.length] || []).forEach(b => { out += boundaryHtml(b); });
  if (st.busy) {
    const last = rounds[rounds.length - 1];
    const a = last.entries.find(e => e.kind === 'assistant');
    if (a) out += '<div class="meta-line" style="display:flex;align-items:center;gap:5px;padding-left:2px"><span class="spin" style="width:9px;height:9px;border:1.4px solid var(--accent);border-top-color:transparent;border-radius:50%;animation:spin .8s linear infinite"></span>本轮运行中 · <span class="mono" style="font-family:ui-monospace,monospace">pi.live.run</span> · 排队的 reset 在工具轮边界落地</div>';
  }
  if (st.last && st.last.http === 409) {
    out += '<div class="notice bad">' + I('warn', 'i sm') + '<span><b>409</b> · ' + esc(st.last.body.error) +
      '<span class="mono"> · 不排队；与消息的 whenBusy=queue 不是同一套</span></span>' +
      '<span class="btns"><button class="btn sm" data-act="busy-off">让这一轮结束</button></span></div>';
  }
  if (def.key === 's09') return '';
  return out;
}

function chatPane(def, st, s) {
  return '<div class="chat">' + chatHead(def, st, s) +
    (def.key === 's03' && st.panelOpen ? ctxPop(st, s) : '') +
    '<div class="msgs">' + msgs(def, st, s) + '</div>' +
    well(def, st, s) +
    '</div>';
}

function notice(st) {
  if (st.queuedReset) {
    return '<div class="notice warn">' + I('clock', 'i sm') + '<span><b>已排队</b>：reset 在当前工具轮结束后生效' +
      '<span class="mono"> · 本轮以 reset 结算（不是模型故障）</span></span>' +
      '<span class="btns"><button class="btn sm" data-act="flush-reset">结束这一轮 · 落地</button></span></div>';
  }
  if (st.busy) {
    return '<div class="notice warn">' + I('clock', 'i sm') + '<span><b>pi.live.run</b> 非 null：排除会 <b>409</b>（不排队）；reset 会排队' +
      '<span class="mono"> · context edit 改的是下一轮取材</span></span>' +
      '<span class="btns"><button class="btn sm" data-act="busy-off">结束这一轮</button></span></div>';
  }
  return '';
}

function receipt(st) {
  if (!st.last) return '';
  const r = st.last;
  const cls = r.ok === false ? (r.http === 'disabled' ? 'dis' : 'bad') : (r.queued ? 'ok' : 'ok');
  const verb = r.verb === 'restore' ? 'restore' : (r.queued ? 'reset queued' : (r.body && r.body.entryId === 0 ? 'no-op' : (r.ok ? 'receipt' : 'error')));
  return '<div class="receipt"><span class="http ' + cls + '">' + (r.http === 'disabled' ? 'OFF' : r.http) + '</span>' +
    '<b>' + verb + '</b><span class="body">' + esc(bodyJson(r.body)) + '</span>' +
    (r.note ? '<span class="note">' + esc(r.note) + '</span>' : '') +
    (r.gaps ? '<span class="gap">gaps ' + esc(JSON.stringify(r.gaps)) + '</span>' : '') + '</div>';
}

function resetBtns(st, extra) {
  const dis = st.capReset === false;
  return (extra || '') +
    '<button class="btn sm" data-act="reset" title="手动 reset：开新上下文，旧 entry 全保留">◫ 重置上下文</button>' +
    '<button class="btn sm" data-act="handoff" title="工具 control.handoff：自动写一条 pi.reset，run 继续">⇢ 工具 handoff</button>';
}

function well(def, st, s) {
  const hint = {
    s01: '目录右上「选择」→ 勾轮次 → 底部「排除所选」；行内 ⊘ 是单条。',
    s02: 'hover 气泡出方框，勾完在聊天底部浮条提交；⊘ 是单条。',
    s03: '眼睛点即生效；聊天顶栏「上下文」是批量开关表。',
    s04: '右侧清单是「模型将看到什么」；勾条 → 排除所选。',
    s05: '目录「区间」→ 点起点、点终点 → 底部排除这一段。',
    s06: '目录行「＋」进托盘，看清 token 差再一次性提交。',
    s07: '敲 / 或点顶栏「上下文面板」；空格勾、↵ 提交。',
    s08: '灰段就是封存堆：堆头勾整堆 → 底部恢复所选。',
    s09: '左历史、右上下文；点左边的条目就从右边消失。',
    s10: '排除进右侧收件箱，原位灰带不动；收件箱里批量恢复。'
  }[def.key];
  return '<div class="well"><div class="cgroup">' +
    (def.key === 's02' ? floatBar(st, s) : '') +
    (def.key === 's07' && st.palette.open ? palette(st, s) : '') +
    (def.key === 's06' ? trayHtml(st, s) : '') +
    (def.key !== 's03' ? notice(st) : '') +
    receipt(st) +
    '<div class="composer"><div class="input"><span class="ph">' + esc(hint) + '</span></div>' +
    '<div class="bar"><div class="tools"><span class="ti">' + I('plus', 'i sm') + '</span>' +
    '<span class="ti ' + (st.cap ? '' : 'off') + '" title="' + (st.cap ? '上下文排除' : '服务端未声明这个功能') + '">' + I('eye', 'i sm') + '</span>' +
    (def.key === 's01' ? '<span class="ti" data-act="multi-toggle" title="勾选模式" style="cursor:pointer">' + I('check', 'i sm') + '</span>' : '') +
    '</div><span class="grow"></span>' +
    (st.queuedReset ? '<button class="stop" data-act="flush-reset">' + I('clock', 'i sm') + ' 落地 reset</button>' : '<span class="send">发送</span>') +
    '</div>' +
    '<div class="hint"><span>' + (st.cap ? 'contextExclusions: true' : 'contextExclusions: false · 入口灰') + '</span><span class="kbd">Ctrl+↵</span></div>' +
    '</div></div></div>';
}

function toastHtml(st) {
  if (!st.toast) return '';
  return '<div class="toast ' + (st.toast.tone || '') + '">' + I(st.toast.tone === 'bad' ? 'warn' : 'info', 'i sm') +
    '<span>' + esc(st.toast.msg) + '</span>' + (st.toast.mono ? '<span class="mono">' + esc(st.toast.mono) + '</span>' : '') +
    '<button data-act="toast-close">×</button></div>';
}

/* ═════════════════════════ 各方案的「操作面」 ═════════════════════════ */
function floatBar(st, s) {
  if (!st.sel.size) return '';
  return '<div class="floatbar"><span>已选 <b>' + st.sel.size + '</b> 条</span>' +
    '<span class="tok">−' + fmtTok(tokOfSel(st)) + ' tokens</span>' +
    '<button class="btn pri" data-act="sel-exclude">排除</button>' +
    '<button class="btn" data-act="sel-clear">清空</button></div>';
}

/* 03：上下文开关浮层 —— 即时生效，没有提交按钮 */
function ctxPop(st, s) {
  const days = [];
  s.rounds.forEach(r => {
    if (!days.length || days[days.length - 1].day !== r.day) days.push({ day: r.day, rounds: [] });
    days[days.length - 1].rounds.push(r);
  });
  const sw = (on, dis, act, args) =>
    '<label class="tgl"><input type="checkbox" ' + (on ? 'checked' : '') + (dis ? ' disabled' : '') +
    ' data-act="' + act + '" ' + (args || '') + '><span class="sw"></span></label>';
  return '<div class="ctxpop"><div class="ph"><b>上下文可见性</b><span class="mono">' + s.ctxCount + ' 条在 · ' + s.excludedCount + ' 条灰</span>' +
    '<button class="btn sm ghost" data-act="panel-toggle" style="margin-left:4px">收起</button></div>' +
    '<div class="pb">' + days.map(d => {
      const allOut = d.rounds.every(r => r.gray === 'excluded');
      return '<div class="swhead">' + esc(d.day) + '<span class="ln"></span>' +
        '<span style="display:inline-flex;gap:4px;align-items:center">' +
        '<button class="btn mini" data-act="panel-day" data-day="' + esc(d.day) + '" data-mode="exclude" ' + (st.cap ? '' : 'disabled') + '>全排除</button>' +
        '<button class="btn mini" data-act="panel-day" data-day="' + esc(d.day) + '" data-mode="restore">全恢复</button></span></div>' +
        d.rounds.map(r => '<div class="swrow' + (r.gray ? ' gray' : '') + '">' + sw(!r.gray, r.gray === 'reset', 'round-toggle', 'data-no="' + r.no + '"') +
          '<span class="no">' + r.no + '</span><span class="t">' + esc(r.title) + '</span>' +
          (r.gray === 'reset' ? '<span class="why">reset 之前</span>' :
            (r.gray === 'excluded' ? '<span class="why">已排除</span>' : (r.excludedCount ? '<span class="why">' + r.excludedCount + ' 条灰</span>' : ''))) +
          '</div>').join('');
    }).join('') + '</div>' +
    '<div class="pf">' + notice(st) + resetBtns(st) + '<div>开关即请求：一轮一次审计；reset 段没有开关（只能 fork / 往回翻）。</div>' +
    receipt(st) + '</div></div>';
}

/* 06：待排除托盘（输入区上方） */
function trayHtml(st, s) {
  const byRound = {};
  st.tray.forEach(id => { const r = entryRound(id); if (r) (byRound[r.no] = byRound[r.no] || []).push(id); });
  const nos = Object.keys(byRound).map(Number).sort((a, b) => a - b);
  const tok = tokOfSel({ sel: st.tray });
  return '<div class="tray"><div class="th"><b>待排除</b><span class="ct">' + (nos.length ? nos.length + ' 轮 · ' + st.tray.size + ' 条' : '空') + '</span>' +
    '<span class="tok">下一轮 −' + fmtTok(tok) + ' tokens</span></div>' +
    (nos.length ? '<div class="chips">' + nos.map(no => {
      const r = roundByNo(no);
      return '<span class="tchip">' + esc(r.title) + '<button class="x" data-act="tray-add" data-no="' + no + '" title="从托盘移除">×</button></span>';
    }).join('') + '</div>' : '<div class="tf"><span class="hint">目录行「＋」把整轮放进托盘；单条仍走行内 ⊘。</span></div>') +
    '<div class="tf"><button class="btn pri" data-act="tray-apply" ' + (!st.cap || !st.tray.size ? 'disabled' : '') + '>排除 ' + (nos.length || 0) + ' 项</button>' +
    '<button class="btn" data-act="tray-clear">清空</button><span class="hint">一次请求 · 一条审计 · 全成或全不成</span></div>' +
    '</div>';
}

/* 04：右侧「模型上下文」清单 */
function ctxPanel(st, s) {
  const rows = s.rounds.filter(r => r.inCtx > 0);
  const outRows = s.rounds.filter(r => r.entries.some(e => e.cause === 'excluded'));
  return '<div class="sidecol"><div class="side-h"><div class="t">模型上下文' +
    '<span class="mono">下一轮 ' + s.ctxCount + ' 条 · ' + fmtTok(s.tokens) + '</span></div>' +
    '<div class="s">全部 ' + s.entries.length + ' 条 · 已排除 ' + s.excludedCount + ' · reset 之前 ' + s.resetCount + '</div></div>' +
    '<div class="side-b">' +
    '<div class="side-sec"><span class="lbl">会进 prompt</span><span class="ln"></span><span class="hint">点「移除」即时生效</span></div>' +
    (rows.length ? rows.map(r => '<div class="ctrow' + (r.entries.some(e => st.sel.has(e.id)) ? ' on' : '') + '">' +
      navSel(r, st, 's04') + '<div class="t"><span class="q">' + r.no + '. ' + esc(r.title) + '</span>' +
      '<span class="m">' + r.inCtx + '/' + r.entries.length + ' 条 · ' + fmtTok(r.tok) + ' tok' +
      (r.excludedCount ? ' · ' + r.excludedCount + ' 条灰' : '') + '</span></div>' +
      '<span class="acts"><button class="q2" data-act="exclude-round" data-no="' + r.no + '" ' + (st.cap ? '' : 'disabled') + '>移除</button></span></div>').join('')
      : '<div class="nav-empty">上下文空了 —— 下一轮会收敛成 <span style="font-family:ui-monospace,monospace">unanswered (nothing_to_answer)</span>，不是引擎坏了。</div>') +
    '<div class="side-sec"><span class="lbl">不在上下文</span><span class="ln"></span><span class="hint">' + outRows.length + ' 轮</span></div>' +
    (outRows.length ? outRows.map(r => r.entries.filter(e => e.cause === 'excluded').map(e =>
      '<div class="ctrow gray"><div class="t"><span class="q">' + esc(e.text) + '</span>' +
      '<span class="m">#' + e.id + ' · ' + fmtTok(e.tok) + ' tok · 审计 #' + (e.by || '?') + '</span></div>' +
      '<span class="acts"><button class="q2" data-act="restore-entry" data-id="' + e.id + '" ' + (st.cap ? '' : 'disabled') + '>恢复</button></span></div>').join('')).join('')
      : '<div class="nav-empty">没有条目级排除。</div>') +
    (s.resetCount ? '<div class="side-sec"><span class="lbl">reset 之前 · 不可 restore</span><span class="ln"></span></div><div class="nav-empty">' +
      s.resetCount + ' 条只属于旧上下文；要拿回来只能 fork / 往回翻（不是 restore）。</div>' : '') +
    '</div>' +
    '<div class="side-f">' +
    (st.sel.size ? '<div class="selbar"><span>已选 <b>' + st.sel.size + '</b> 条</span><span class="tok">−' + fmtTok(tokOfSel(st)) + '</span><span style="flex:1"></span>' +
      '<button class="btn pri" data-act="sel-exclude" ' + (st.cap ? '' : 'disabled') + '>排除所选</button><button class="btn" data-act="sel-clear">取消</button></div>'
      : '<div class="sum" style="font-size:10px;color:var(--muted)">勾左侧清单做批量，或逐条「移除」。</div>') +
    '<div style="display:flex;gap:4px;flex-wrap:wrap">' + resetBtns(st) +
    '<button class="btn sm" data-act="all-exclude" title="把当前上下文全部排除（演示 nothing_to_answer）" ' + (st.cap ? '' : 'disabled') + '>全部收起</button></div>' +
    '</div></div>';
}

function navSel(r, st) {
  const all = r.entries.every(e => st.sel.has(e.id));
  return '<button class="selbox" role="checkbox" aria-checked="' + all + '" data-act="select-round" data-no="' + r.no + '">✓</button>';
}

/* 10：排除收件箱（右侧） */
function inboxPanel(st, s) {
  const rows = [];
  s.rounds.forEach(r => {
    const ex = r.entries.filter(e => e.cause === 'excluded');
    if (ex.length) rows.push({ r, ex });
  });
  const selEx = [...st.sel].filter(id => s.entries.find(e => e.id === id && e.cause === 'excluded'));
  return '<div class="sidecol narroww"><div class="side-h"><div class="t">排除收件箱<span class="mono">' + s.excludedCount + ' 条</span></div>' +
    '<div class="s">条目还在库里 · restore 回原位 · 顺序不动</div></div>' +
    '<div class="side-b">' +
    (rows.length ? rows.map(g => '<div class="side-sec">第 ' + g.r.no + ' 轮 · ' + esc(g.r.title) + '<span class="ln"></span></div>' +
      g.ex.map(e => '<div class="inboxrow' + (st.sel.has(e.id) ? ' on' : '') + '">' +
        '<button class="selbox" role="checkbox" aria-checked="' + st.sel.has(e.id) + '" data-act="select-entry" data-id="' + e.id + '">✓</button>' +
        '<div class="t"><span class="q">' + (e.kind === 'user' ? '我：' : '') + esc(e.text) + '</span>' +
        '<span class="m">#' + e.id + ' · ' + fmtTok(e.tok) + ' tok · 审计 #' + (e.by || '?') + '</span></div>' +
        '<button class="rs" data-act="restore-entry" data-id="' + e.id + '" ' + (st.cap ? '' : 'disabled') + '>恢复</button></div>').join('')).join('')
      : '<div class="pane"><div class="empty"><b>收件箱空</b><span>没有条目级排除；reset 之前的条目不算。</span></div></div>') +
    '<div class="arc">◫ reset 之前那 ' + s.resetCount + ' 条不在这里 —— 它们不是「被排除」，要回去只能 fork。</div>' +
    '</div>' +
    '<div class="side-f"><div style="display:flex;gap:4px;flex-wrap:wrap">' +
    '<button class="btn sm ' + (st.cap && selEx.length ? 'pri' : '') + '" data-act="inbox-restore-sel" ' + (!st.cap || !selEx.length ? 'disabled' : '') + '>恢复所选 ' + (selEx.length || 0) + ' 条</button>' +
    '<button class="btn sm" data-act="inbox-restore-all" ' + (!st.cap || !s.excludedCount ? 'disabled' : '') + '>全部恢复</button>' +
    '<button class="btn sm ghost" data-act="open-drawer">收起</button></div>' +
    '<div style="font-size:9px;color:var(--muted)">目录列原位灰带不动；这里只是恢复入口。</div></div></div>';
}

/* 07：/context 命令面板 */
function palette(st, s) {
  const q = st.palette.q.toLowerCase();
  const rounds = s.rounds.filter(r => !q || r.title.toLowerCase().includes(q) || ('r' + r.no).includes(q));
  const sel = st.sel.size;
  return '<div class="palette"><div class="palh"><b>/context</b>' +
    '<input id="palQ" value="' + esc(st.palette.q) + '" placeholder="按轮标题过滤；空格勾选、↵ 提交" data-act="pal-q" autocomplete="off" spellcheck="false">' +
    '<span class="mono">' + rounds.length + ' 轮 · ' + sel + ' 已选</span>' +
    '<button class="btn sm ghost" data-act="pal-close">esc</button></div>' +
    '<div class="palb">' + (rounds.length ? rounds.map(r => {
      const all = r.entries.every(e => st.sel.has(e.id));
      const dis = r.gray === 'reset';
      return '<div class="prow' + (all ? ' sel' : '') + (r.gray ? ' gray' : '') + '" data-act="pal-row" data-no="' + r.no + '">' +
        '<button class="selbox" aria-checked="' + all + '" ' + (dis ? 'disabled' : '') + '>' + (all ? '✓' : '') + '</button>' +
        '<span class="no">' + r.no + '</span><span class="t">' + esc(r.title) + '</span>' +
        '<span class="k">' + r.entries.length + ' 条 · ' + fmtTok(r.tok) + '</span>' +
        '<span class="st">' + (r.gray === 'reset' ? 'reset 之前 · 不可选' : (r.gray === 'excluded' ? '已排除 · 空格恢复' : (all ? 'selected' : 'in ctx'))) + '</span></div>';
    }).join('') : '<div class="none">没有匹配的轮次；↵ 只在有选择时可提交。</div>') + '</div>' +
    '<div class="palf"><kbd>空格</kbd>切换 <kbd>↵</kbd>提交 <kbd>esc</kbd>关闭 <span style="margin-left:auto"></span>' +
    '<button class="btn sm pri" data-act="pal-apply" ' + (st.cap && sel ? '' : 'disabled') + '>排除 / 恢复 已选 ' + sel + '</button>' +
    '<button class="btn sm" data-act="pal-reset">/context reset</button>' +
    '<button class="btn sm" data-act="pal-restore-all">/context restore all</button></div></div>';
}

/* 09：左右对照 */
function historyPane(st, s) {
  const rows = s.rounds.map(r => '<div class="side-sec"><span class="lbl">第 ' + r.no + ' 轮 · ' + esc(r.title) + '</span><span class="ln"></span></div>' +
    r.entries.map(e => {
      const sel = st.sel.has(e.id);
      return '<div class="drow' + (e.cause ? ' ex' : '') + (sel ? ' sel' : '') + '" data-act="select-entry" data-id="' + e.id + '">' +
        '<button class="selbox" role="checkbox" aria-checked="' + sel + '" tabindex="-1">' + (sel ? '✓' : '') + '</button>' +
        '<span class="dd"></span><div class="dt">' + (e.kind === 'user' ? '我：' : (e.kind === 'tool' ? '工具：' : '')) + esc(e.text) + '</div>' +
        '<span class="who">' + (e.cause === 'reset' ? 'reset 前' : (e.cause === 'excluded' ? '已排除' : '在上下文')) + '</span>' +
        '<span class="tk">' + fmtTok(e.tok) + '</span></div>';
    }).join('')).join('');
  return '<div class="pane"><div class="pane-h"><b>历史 · 全量</b><span class="mono">' + s.entries.length + ' 条 · 一条不丢</span>' +
    '<span class="g"></span><span class="mono">勾选 → 下方排除</span></div>' +
    '<div class="pane-b">' + rows + '</div>' +
    '<div class="pane-f">' + (st.sel.size
      ? '<div class="selbar"><span>已选 <b>' + st.sel.size + '</b> 条</span><span class="tok">−' + fmtTok(tokOfSel(st)) + '</span><span style="flex:1"></span>' +
        '<button class="btn pri" data-act="sel-exclude" ' + (st.cap ? '' : 'disabled') + '>排除 ' + st.sel.size + ' 条</button>' +
        '<button class="btn" data-act="sel-clear">清空</button></div>'
      : '<div class="sum" style="font-size:9.5px;color:var(--muted)">勾左边 → 右边同帧少一条；点右边 → 左边回原位。</div>') +
    '</div></div>';
}

function ctxPane(st, s) {
  const rows = s.rounds.filter(r => r.inCtx > 0);
  return '<div class="pane"><div class="pane-h"><b>模型上下文</b><span class="mono">下一轮 ' + s.ctxCount + ' 条 · ' + fmtTok(s.tokens) + ' tok</span>' +
    '<span class="g"></span><span class="mono">点条目拿掉</span></div>' +
    '<div class="pane-b">' +
    (rows.length ? rows.map(r => '<div class="side-sec"><span class="lbl">第 ' + r.no + ' 轮</span><span class="ln"></span><span class="hint">' + fmtTok(r.tok) + ' tok</span></div>' +
      r.entries.filter(e => !e.cause).map(e => '<div class="drow' + (st.cap ? '' : ' dis') + '"' + (st.cap ? ' data-act="exclude-entry" data-id="' + e.id + '"' : '') + '>' +
        '<span class="dd"></span><div class="dt">' + (e.kind === 'user' ? '我：' : (e.kind === 'tool' ? '工具：' : '')) + esc(e.text) + '</div>' +
        '<span class="who">⊘ 拿掉</span><span class="tk">' + fmtTok(e.tok) + '</span></div>').join('')).join('')
      : '<div class="empty"><b>模型手里什么也没有</b><span>全部排除 → 下一轮收敛成 <b>unanswered</b>（reason: <span class="mono">nothing_to_answer</span>），这是你的选择，不是引擎坏了。</span></div>') +
    '</div>' +
    '<div class="pane-f"><div style="display:flex;gap:4px;flex-wrap:wrap">' + resetBtns(st) + '</div>' + receipt(st) + '</div></div>';
}

/* ═════════════════════════ 场景元数据 ═════════════════════════ */
const SCENES = [
  {
    key: 's01', no: '01', name: '目录勾选', intent: '目录列进入勾选模式，底部一条批量条', tag: '多选 · 目录即操作面',
    why: '把挑选这件事留在目录列：勾选模式一开，每行前多一个方框，底部一条「已选 N 轮 · 排除」；单条走行内 ⊘。聊天区不提供第二个删除入口，只回显灰态和 restore —— 一个动作只留一个入口。',
    where: '操作面：目录列（勾轮 → 底部批量条）；回执写在输入区上方。',
    chips: ['单条 ⊘', '勾选批量', '灰带合并', '两种成因分开', '部分排除计数', 'reset 全灰', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 1,
    steps: ['点目录右上「选择」→ 勾第 5、6 轮 → 底部「排除所选」：两轮并成一条灰带（连续、同成因）。',
      '点灰带标题展开 → 其中一条「恢复」把中间一轮拿回来：带子当场裂成两段（非灰轮断段）。',
      '控制条开「会话忙」再点任意 ⊘ → 409 不排队；点「工具 handoff」→ 自动边界、run 继续。']
  },
  {
    key: 's02', no: '02', name: '正文勾选', intent: '勾选发生在气泡上，浮动批量条跟随', tag: '正文优先 · 目录只回显',
    why: '上下文是聊天正文本身，就在正文上挑：hover 出方框，勾选后气泡描边，聊天底部浮一条「已选 3 条 · 排除」。目录列只做镜子 —— 灰带、部分计数、边界都由 #94 派生量画，不挂任何删除按钮。',
    where: '操作面：聊天气泡（hover 勾选框 / ⊘）；目录列只读。',
    chips: ['气泡勾选', '单条 ⊘', 'toolCall 组 gaps', '灰带合并', '部分排除计数', 'reset 全灰', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 2,
    steps: ['勾第 5 轮的两条气泡 → 浮动条「排除 2 条」：整轮变灰带。',
      '只勾第 4 轮的 assistant（toolCall）→ 排除 → 400 + gaps；点「补齐另一半」再提交。',
      '勾一组跨轮批量排除 → 相邻灰带合并；点灰气泡里的「恢复」验证顺序不动。']
  },
  {
    key: 's03', no: '03', name: '可见性开关', intent: '每轮一个眼睛，点即生效（不暂存）', tag: '即时 · 开关语义',
    why: '不发明「删除」，只调可见性：目录列每行一个眼睛，点一下这轮就灰（= 模型不看），再点回来。批量不进勾选模式，走聊天顶栏的「上下文 · N 轮」浮层：按天 / 按轮一键，群里全是开关，改完即生效。',
    where: '操作面：目录行的眼睛 + 聊天顶栏浮层里的开关表；没有底部提交条。',
    chips: ['眼睛单条', '按天整批', '即时生效', '灰带合并', 'reset 段无开关', 'reset 全灰', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 1,
    steps: ['点第 3 轮的眼睛 → 立刻灰（一条 1 轮的带）；再点回来。',
      '开聊天顶栏「上下文」→ 按天「全排除」/ 逐轮开关；浮层里 reset 段显示「reset 之前」且没有开关。',
      '开「会话忙」再点眼睛 → 409，开关不先改（本地不预演成功）。']
  },
  {
    key: 's04', no: '04', name: '上下文清单', intent: '右侧常驻「模型将看到什么」，从清单里移除', tag: '反向视图 · 常驻 296px',
    why: '不看历史，看下一轮：右侧一条「模型上下文」列，按条列出真正会进 prompt 的条目和 token；不想要的点「移除」，被移除的落到下面「不在上下文」区，可恢复。目录列仍然画灰带（同一份投影），两处不打架。',
    where: '操作面：右侧 296px 清单；聊天区让到 435px。',
    chips: ['清单移除', '勾条批量', '不在上下文可恢复', '灰带合并', 'reset 不可 restore', '全部收起', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 0,
    steps: ['右侧清单勾 3 条 → 底部「排除所选」：目录列同帧出灰带。',
      '从「不在上下文」区点「恢复」→ 回清单原位，顺序不变。',
      '点「全部收起」→ 目录列全灰；再点「重置上下文」→ 只剩 reset 之前一段。']
  },
  {
    key: 's05', no: '05', name: '范围选取', intent: '点起点、点终点，一次排除连续一段', tag: '区间 · 时间轴',
    why: '上下文是时间轴：点第一轮做起点、点另一轮做终点，中间整段高亮，底部一条「排除第 4–6 轮（6 条）」；单条仍走行内 ⊘。适合「把上周那一坨一起拿掉」—— 不用逐行勾。',
    where: '操作面：目录列（「区间」模式，点两下成段）；汇总条在目录列底部。',
    chips: ['两点成段', '单条 ⊘', '整段批量', '灰带合并', 'reset 全灰', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 1,
    steps: ['点「区间」→ 点第 3 轮 → 点第 6 轮：整段高亮，底部报「4 轮 · 8 条」。',
      '点「排除这一段」→ 连续同成因合成一条长灰带（含原本就灰的两轮）。',
      '点灰带里单条恢复 → 断段；「取消」只清选择，不发请求。']
  },
  {
    key: 's06', no: '06', name: '暂存托盘', intent: '选择先进托盘，看清 token 差再一次性提交', tag: '暂存 · 一次提交',
    why: '挑上下文是批量动作，先攒：目录行「＋」把整轮放进输入区上方的托盘，托盘写清「3 项 · 下一轮 −1.8k tokens」，再按「排除 3 项」一次性提交 —— 一条审计 entry、请求要么全成要么全不成。单条不等托盘，行内 ⊘ 立即生效。',
    where: '操作面：目录行「＋」→ 输入区上方托盘（可逐个移除）；单条走 ⊘。',
    chips: ['托盘暂存', 'token 预演', '一次提交', '单条立即', '灰带合并', 'reset 全灰', '忙时 409 托盘不丢', '能力声明灰'],
    hot: 1,
    steps: ['点第 3、5 轮的「＋」→ 托盘「2 轮 · −1.x k」；把第 5 轮从托盘移除。',
      '点「排除 2 项」→ 回执只有一条审计 #60；目录列两轮合并成一条灰带。',
      '再攒两条后开「会话忙」再提交 → 409；托盘不丢（请求没发出去、也没排队）。']
  },
  {
    key: 's07', no: '07', name: '命令面板', intent: '键盘优先：/context 面板里空格勾、回车排除', tag: '键盘 · 浮层',
    why: '把批量挑选做成一条命令：输入框敲 / 或点顶栏「上下文面板」打开 <code>/context</code>，列表按轮展开，空格勾、↵ 提交；面板底栏实时写「已选 2 条 · −1.1k」。鼠标保留行内 ⊘ 做单条，目录列不再有勾选框。',
    where: '操作面：聊天区底部浮层面板（输入框上方），键盘驱动。',
    chips: ['空格勾选', '↵ 批量提交', '/context reset', '单条 ⊘', '灰带合并', 'reset 全灰', '忙时 409', '能力声明灰'],
    hot: 1,
    steps: ['敲 / 或点顶栏「上下文面板」→ 面板打开，列出 8 轮。',
      '点第 3、5 轮（或空格）→ ↵ 提交：面板关、目录列出灰带；重开面板再空格恢复一条。',
      '面板底栏「/context reset」→ 走 reset 排队路径；「restore all」清掉条目级灰。']
  },
  {
    key: 's08', no: '08', name: '封存段', intent: '灰段本身就是可折叠的封存堆，按成因分堆', tag: '灰-first · 整堆恢复',
    why: '反着画：不把灰当失败态，而当「封存」。目录列直接画堆：同成因连续灰轮一堆，堆头像文件卡一样写「2 轮 · 11:05–11:20」；点堆头整堆勾选 → 底部「恢复所选」。reset 堆标「不可 restore」，只给「看边界」。',
    where: '操作面：目录列的封存堆（堆头勾选 / 展开单条）；汇总条在目录列底部。',
    chips: ['封存堆', '整堆勾选', '整堆恢复', '堆内单条', '按成因分堆', 'reset 堆不可 restore', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 1,
    steps: ['点灰堆头的勾选框 → 整堆进入选择，底部「恢复所选 4 条」。',
      '展开堆 → 单条恢复；恢复中间一条后堆当场裂成两堆（同成因才合并）。',
      '点 reset 堆的「看边界」→ 聊天展开边界；reset 段没有「恢复」按钮。']
  },
  {
    key: 's09', no: '09', name: '对照分屏', intent: '左「历史全量」、右「模型上下文」，点左边就从右边消失', tag: '对照 · 双向',
    why: '把「模型看什么」摆在旁边：左栏全量历史（可勾选），右栏只列下一轮真会进 prompt 的条目和 token。点左边一条 → 右边当场消失；点右边一条 → 回到左边原位。两边都真实反映同一份投影，目录列照旧合并灰带。',
    where: '操作面：聊天区左右分屏（各 ~365px）；操作栏在下方。',
    chips: ['左勾右减', '右点回左', 'token 实时', 'nothing_to_answer', '灰带合并', 'reset 全灰', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 2,
    steps: ['左栏勾 2 条 → 下方「排除 2 条」：右栏同帧少两条、token 往下掉。',
      '点右栏一条「拿掉」→ 左栏对应条目变灰；点左栏该条 → 回右栏原位。',
      '把右栏清空 → 「nothing_to_answer」提示；目录列一段全灰。']
  },
  {
    key: 's10', no: '10', name: '排除收件箱', intent: '已排除的进收件箱，批量恢复；目录原位置留灰带', tag: '回收站 · 恢复优先',
    why: '排除不该是单向的：被排除的条目同时进右侧「收件箱」，在那儿勾选批量恢复；目录列的原位置仍然画合并灰带（不是搬走），点灰带就跳到收件箱。单条 ⊘ 进箱，单条「恢复」出箱。',
    where: '操作面：右侧 268px 收件箱（目录灰带可点开）；灰带原位不动。',
    chips: ['收件箱', '批量恢复', '原位灰带', '点带跳箱', '两种成因分开', 'reset 全灰', 'handoff 自动边界', '忙时 409', '能力声明灰'],
    hot: 1,
    steps: ['点第 5 轮行内 ⊘ → 收件箱多一条，目录列出 1 轮灰带。',
      '收件箱勾 3 条 → 「恢复所选」：灰带变短 / 裂段，条目回原位。',
      '点「全部恢复」→ 只剩 reset 之前那一段灰（不可 restore）—— 两种成因一眼分开。']
  }
];

/* ═════════════════════════ 场景装配 ═════════════════════════ */
function chatArea(def, st, s) {
  if (def.key === 's09') return '<div class="chatwrap"><div class="split">' + historyPane(st, s) + ctxPane(st, s) + '</div></div>';
  let side = '';
  if (def.key === 's04') side = ctxPanel(st, s);
  else if (def.key === 's10' && st.drawer) side = inboxPanel(st, s);
  return '<div class="chatwrap">' + chatPane(def, st, s) + side + '</div>';
}

const STATES = {};
SCENES.forEach(sc => { STATES[sc.key] = Engine.freshState(); STATES[sc.key].__key = sc.key; });
let activeKey = 's01';
let toastSeq = 0;

function renderScene(key) {
  const st = STATES[key];
  const def = SCENES.find(s => s.key === key);
  const s = Engine.stats(st);
  const win = document.getElementById('win-' + key);
  if (!win) return;
  const oldNav = win.querySelector('.nav-body');
  const navTop = oldNav ? oldNav.scrollTop : (st.navScroll || 0);
  st.navScroll = navTop;
  win.innerHTML = (st.toast ? toastHtml(st) : '') + titlebar(def, st, s) +
    '<div class="body">' + rail() + sessionList(st, s) + navColumn(def, st, s) + chatArea(def, st, s) + '</div>';
  const m = win.querySelector('.msgs');
  if (m && !window.__noScroll) m.scrollTop = m.scrollHeight;
  const nb = win.querySelector('.nav-body');
  if (nb && navTop) nb.scrollTop = navTop;
  if (st.palette.open && st.palette.focus) {
    const q = win.querySelector('#palQ');
    if (q) { q.focus(); try { q.setSelectionRange(q.value.length, q.value.length); } catch (e) {} }
  }
}

function toast(st, msg, tone, mono) {
  const t = ++toastSeq;
  st.toast = { msg, tone: tone || '', mono: mono || '', seq: t };
  const key = st.__key;
  setTimeout(() => {
    if (st.toast && st.toast.seq === t) { st.toast = null; if (key === activeKey) renderScene(key); }
  }, 3200);
}

function applyRes(st, res, opts) {
  if (!res) return;
  const o = opts || {};
  if (o.clearSel) st.sel.clear();
  if (o.clearTray) st.tray.clear();
  st.last = res;
  if (res.ok === false) {
    const head = res.http === 409 ? '409 · 会话正忙' : (res.http === 'disabled' ? '入口灰' : '400 · ' + (res.body.error || '').slice(0, 38));
    const extra = res.http === 409 ? '不排队 · 这一轮跑完再发' : (res.http === 'disabled' ? '' : (res.gaps ? '工具组半选 → gaps' : ''));
    toast(st, head, 'bad', extra);
  } else if (res.queued) {
    toast(st, 'reset 已排队 · 工具轮结束后落地', '', 'status: queued');
  } else if (res.body && res.body.entryId === 0) {
    toast(st, '没有状态变化 · entryId 0 · 未铸 entry', '', res.body.requestId);
  } else {
    toast(st, (res.verb === 'restore' ? '已恢复' : '已排除') + ' · 审计 #' + (res.body ? res.body.entryId : '?'), 'ok', res.body ? res.body.requestId : '');
  }
}

function bandById(st, seg) {
  const s = Engine.stats(st);
  return s.bands.find(b => b.seg === seg);
}

function restoreAllIds(st) {
  return Engine.stats(st).entries.filter(e => e.cause === 'excluded').map(e => e.id);
}

function handleAct(key, act, ds, el) {
  ds = ds || {};
  const st = STATES[key];
  const def = SCENES.find(s => s.key === key);
  const no = Number(ds.no || 0), id = Number(ds.id || 0), seg = Number(ds.seg == null ? -1 : ds.seg);
  const s = Engine.stats(st);
  switch (act) {
    case 'multi-toggle':
      st.multi = !st.multi; if (!st.multi) st.sel.clear();
      break;
    case 'select-round': {
      const ids = roundEntries(no);
      const all = ids.every(x => st.sel.has(x));
      ids.forEach(x => all ? st.sel.delete(x) : st.sel.add(x));
      break;
    }
    case 'select-entry':
      if (st.sel.has(id)) st.sel.delete(id); else st.sel.add(id);
      break;
    case 'select-stack': {
      const b = bandById(st, seg); if (!b) break;
      const ids = b.rounds.flatMap(r => r.entries.map(e => e.id));
      const all = ids.every(x => st.sel.has(x));
      ids.forEach(x => all ? st.sel.delete(x) : st.sel.add(x));
      break;
    }
    case 'range-toggle':
      st.rangeMode = !st.rangeMode; st.range = null;
      break;
    case 'range-clear':
      st.range = null; st.rangeMode = false;
      break;
    case 'range-apply': {
      if (!st.range || !st.range.a) break;
      const a = Math.min(st.range.a, st.range.b || st.range.a), b = Math.max(st.range.a, st.range.b || st.range.a);
      const ids = [];
      for (let n = a; n <= b; n++) ids.push(...roundEntries(n));
      const res = Engine.exclude(st, ids); res.verb = 'exclude';
      applyRes(st, res, { clearSel: true });
      st.range = null; st.rangeMode = false;
      break;
    }
    case 'nav-row': {
      if (def.key === 's01' && st.multi) {
        const ids = roundEntries(no); const all = ids.every(x => st.sel.has(x));
        ids.forEach(x => all ? st.sel.delete(x) : st.sel.add(x));
      } else if (def.key === 's05' && st.rangeMode) {
        if (!st.range || !st.range.a || (st.range.a && st.range.b)) st.range = { a: no, b: null };
        else st.range.b = no;
      } else if (def.key === 's06') {
        const ids = roundEntries(no); const all = ids.every(x => st.tray.has(x));
        ids.forEach(x => all ? st.tray.delete(x) : st.tray.add(x));
      } else if (def.key === 's09') {
        const ids = roundEntries(no); const all = ids.every(x => st.sel.has(x));
        ids.forEach(x => all ? st.sel.delete(x) : st.sel.add(x));
      } else if (def.key === 's07') {
        st.palette.open = true; st.palette.q = ''; st.palette.focus = false; st.palette.cursor = 0;
      } else if (def.key === 's02' || def.key === 's03' || def.key === 's10') {
        const idx = s.rounds.findIndex(r => r.no === no);
        if (idx >= 0) st.chatFrom = Math.min(st.chatFrom, idx);
      }
      break;
    }
    case 'exclude-round': {
      const res = Engine.exclude(st, roundEntries(no)); res.verb = 'exclude';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'exclude-entry': {
      const res = Engine.exclude(st, [id]); res.verb = 'exclude';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'restore-entry': {
      const res = Engine.restore(st, [id]); res.verb = 'restore';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'restore-band': {
      const b = bandById(st, seg); if (!b) break;
      const ids = b.rounds.flatMap(r => r.entries.filter(e => e.cause === 'excluded').map(e => e.id));
      if (!ids.length) { toast(st, '这是 reset 段：没有可 restore 的条目', 'bad', '只能 fork / 往回翻'); break; }
      const res = Engine.restore(st, ids); res.verb = 'restore';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'sel-exclude': {
      const ids = [...st.sel];
      if (!ids.length) { toast(st, '先勾选几条', ''); break; }
      const res = Engine.exclude(st, ids); res.verb = 'exclude';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'sel-restore': {
      const ids = [...st.sel].filter(x => { const e = s.entries.find(y => y.id === x); return e && e.cause === 'excluded'; });
      if (!ids.length) { toast(st, '所选里没有可 restore 的条目（reset 段不可 restore）', 'bad'); break; }
      const res = Engine.restore(st, ids); res.verb = 'restore';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'sel-clear':
      st.sel.clear(); st.range = null;
      break;
    case 'tray-add': {
      const ids = roundEntries(no); const all = ids.every(x => st.tray.has(x));
      ids.forEach(x => all ? st.tray.delete(x) : st.tray.add(x));
      break;
    }
    case 'tray-apply': {
      const ids = [...st.tray];
      if (!ids.length) break;
      const res = Engine.exclude(st, ids); res.verb = 'exclude';
      applyRes(st, res, { clearSelection: true, clearTray: true, clearSel: true });
      break;
    }
    case 'tray-clear': st.tray.clear(); break;
    case 'band-toggle':
    case 'stack-toggle': {
      const k = (act === 'stack-toggle' ? 'stack:' : 'band:') + seg;
      if (st.expanded.has(k)) st.expanded.delete(k); else st.expanded.add(k);
      break;
    }
    case 'panel-toggle': st.panelOpen = !st.panelOpen; break;
    case 'panel-day': {
      const day = ds.day;
      const rounds = s.rounds.filter(r => r.day === day);
      if (ds.mode === 'exclude') {
        const ids = rounds.flatMap(r => r.entries.map(e => e.id));
        const res = Engine.exclude(st, ids); res.verb = 'exclude'; applyRes(st, res);
      } else {
        const ids = rounds.flatMap(r => r.entries.filter(e => e.cause === 'excluded').map(e => e.id));
        if (!ids.length) { toast(st, '这一天没有条目级排除', ''); break; }
        const res = Engine.restore(st, ids); res.verb = 'restore'; applyRes(st, res);
      }
      break;
    }
    case 'round-toggle': {
      const r = s.rounds.find(x => x.no === no); if (!r) break;
      if (r.gray === 'reset' || r.entries.every(e => e.cause === 'reset')) { toast(st, 'reset 之前：没有可恢复的条目', 'bad', '只能 fork / 往回翻'); break; }
      if (r.gray === 'excluded') {
        const ids = r.entries.filter(e => e.cause === 'excluded').map(e => e.id);
        const res = Engine.restore(st, ids); res.verb = 'restore'; applyRes(st, res);
      } else {
        const res = Engine.exclude(st, r.entries.map(e => e.id)); res.verb = 'exclude'; applyRes(st, res);
      }
      break;
    }
    case 'tool-open': st.toolOpen = !st.toolOpen; break;
    case 'more': st.chatFrom = 0; break;
    case 'jump-boundary':
      st.chatFrom = 0;
      toast(st, '已展开聊天区边界：reset 之前整段灰，不可 restore', '');
      break;
    case 'open-drawer':
      st.drawer = !st.drawer;
      if (key === 's10' && st.drawer) st.chatFrom = Math.min(st.chatFrom, s.rounds.length - 1);
      break;
    case 'inbox-restore-sel': {
      const ids = [...st.sel].filter(x => s.entries.find(e => e.id === x && e.cause === 'excluded'));
      if (!ids.length) { toast(st, '先在收件箱里勾几条已排除的', ''); break; }
      const res = Engine.restore(st, ids); res.verb = 'restore';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'inbox-restore-all': {
      const ids = restoreAllIds(st);
      if (!ids.length) { toast(st, '没有条目级排除', ''); break; }
      const res = Engine.restore(st, ids); res.verb = 'restore';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'all-exclude': {
      const ids = s.entries.filter(e => !e.cause).map(e => e.id);
      if (!ids.length) { toast(st, '上下文已经空了', ''); break; }
      const res = Engine.exclude(st, ids); res.verb = 'exclude';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'restore-all-excluded': {
      const ids = restoreAllIds(st);
      if (!ids.length) { toast(st, '没有条目级排除', ''); break; }
      const res = Engine.restore(st, ids); res.verb = 'restore';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'pal-toggle':
      st.palette.open = !st.palette.open;
      st.palette.q = ''; st.palette.cursor = 0; st.palette.focus = st.palette.open;
      break;
    case 'pal-close': st.palette.open = false; st.palette.focus = false; break;
    case 'pal-row': {
      const r = roundByNo(no);
      if (!r) break;
      if (r.entries.every(e => e.id < st.contextStart)) { toast(st, 'reset 之前：panel 里不可选', 'bad'); break; }
      const ids = r.entries.map(e => e.id);
      const all = ids.every(x => st.sel.has(x));
      ids.forEach(x => all ? st.sel.delete(x) : st.sel.add(x));
      break;
    }
    case 'pal-apply': {
      const ids = [...st.sel];
      if (!ids.length) break;
      const ex = ids.filter(x => st.excluded.has(x));
      const fresh = ids.filter(x => !st.excluded.has(x));
      let res;
      if (!fresh.length) { res = Engine.restore(st, ex); res.verb = 'restore'; }
      else { res = Engine.exclude(st, fresh); res.verb = 'exclude'; }
      applyRes(st, res, { clearSel: true });
      st.palette.open = false; st.palette.focus = false;
      break;
    }
    case 'pal-reset': Engine.reset(st, { handoff: MANUAL_HANDOFF }); st.palette.open = false; break;
    case 'pal-restore-all': {
      const ids = restoreAllIds(st);
      if (!ids.length) { toast(st, '没有条目级排除', ''); break; }
      const res = Engine.restore(st, ids); res.verb = 'restore';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'fill-gaps': {
      (st.last && st.last.gaps || []).forEach(g => st.sel.add(g.missingEntryId));
      const ids = [...st.sel];
      const res = Engine.exclude(st, ids); res.verb = 'exclude';
      applyRes(st, res, { clearSel: true });
      break;
    }
    case 'reset': {
      const res = Engine.reset(st, { handoff: MANUAL_HANDOFF });
      applyRes(st, res);
      if (!res.queued) st.chatFrom = Math.max(0, s.rounds.length - 2);
      break;
    }
    case 'handoff': {
      const res = Engine.reset(st, { auto: true, handoff: AUTO_HANDOFF });
      applyRes(st, res);
      if (!res.queued) st.chatFrom = Math.max(0, s.rounds.length - 2);
      break;
    }
    case 'flush-reset': {
      const res = Engine.flushQueuedReset(st);
      if (res) { st.chatFrom = Math.max(0, s.rounds.length - 2); applyRes(st, res); }
      break;
    }
    case 'busy-off': {
      st.busy = false;
      toast(st, '本轮结束（run 已离场）', '', st.queuedReset ? 'reset 仍排着，点「落地」' : '');
      break;
    }
    case 'toast-close': st.toast = null; break;
    case 'view-entry': {
      const r = entryRound(id);
      if (r) st.chatFrom = Math.min(st.chatFrom, s.rounds.findIndex(x => x.no === r.no));
      break;
    }
    default: break;
  }
  renderScene(key);
  if (key === activeKey) syncControls();
}

/* ═════════════════════════ 页面 / 控制条 / 事件 ═════════════════════════ */
const MANUAL_HANDOFF = '继续做挑选式上下文：先把入口灰态和忙时路径收掉。';
const AUTO_HANDOFF = '失败集中在目录灰段合并；接着修那里。';

function pageHeader() {
  return '<h1>Desk-A6R · 挑选式上下文管理 · 十方案</h1>' +
    '<p class="lede">骨架是 Desk 的<b>真实四栏</b>：图标条 <code>56</code> →「会话列表 <code>253</code>」→「你问过的 <code>240</code>」→ 聊天区（1280×800 默认窗口）。聊天区只画最近 4 轮的短主视图，更早的在「展开」里；工具卡用已定案的 <b>#81 方案 12</b>（聚合卡 ⇄ 左侧刻度时间轴）。<br>' +
    '本票只改<b>上下文挑选这一层</b>：单条 ⊘、勾选批量、灰化与合并、reset 全量、handoff 自动边界、忙时排队 / 409、入口灰态。十套方案共用同一份引擎状态机：' +
    '<b>灰 = 模型已经不看这条</b>；<b>连续、同成因</b>的灰轮合并成一条带；<b>Excluded</b>（条目级排除，可 restore）与 <b>Reset</b>（在 <code>context.startEntryId</code> 之前，只能 fork / 往回翻）两种成因分开，中间夹非灰轮就断段。' +
    '数据形状照 #94 的投影派生（<code>gray</code> / <code>gray_segment</code> / <code>excluded</code>），写路径照 <code>Nous#167</code> 的契约画（<b>未上线</b>：今天的部署引擎没有 <code>POST /v1/sessions/:id/context/exclusions</code>；能力声明 false 时入口一律灰，真引擎上今天就是灰的）；回执口径（200 / 400+gaps / 409 / 幂等重放；忙时<b>不排队</b>），reset 仍走 <code>context.startEntryId</code>，不新增第二个边界概念。</p>';
}

function legend() {
  return '<div class="legend">' +
    '<span><i class="lg-ex"></i>条目级排除 · 模型不看（可 restore）</span>' +
    '<span><i class="lg-reset"></i>reset 之前 · 不可 restore（只能 fork / 往回翻）</span>' +
    '<span><i class="lg-part"></i>部分排除 · 这一轮还有正文在上下文</span>' +
    '<span><i class="lg-live"></i>正在跑（pi.live.run）· 排除会 409</span>' +
    '<span><i class="lg-sel"></i>已勾选</span>' +
    '<span><i class="lg-cap"></i>入口灰 · 服务端未声明（不靠 404 猜）</span>' +
    '<span style="color:#777">同一份会话：8 轮（昨天 15:02 → 今天 14:26）· 一次手动 reset #20 · 两条审计 · 一次 409</span>' +
    '</div>';
}

function controlBar() {
  return '<div class="dbar" role="group" aria-label="演示控制条">' +
    '<span class="lbl">引擎</span>' +
    '<div class="seg" id="segCap"><button data-cap="1" aria-pressed="true" title="capabilities.agent.features.contextExclusions = true">contextExclusions true</button>' +
    '<button data-cap="0" aria-pressed="false" title="声明 false：所有排除入口灰、理由「服务端未声明这个功能」">false</button></div>' +
    '<div class="seg" id="segBusy"><button data-busy="0" aria-pressed="true" title="pi.live.run = null">空闲</button>' +
    '<button data-busy="1" aria-pressed="false" title="pi.live.run 非 null：排除 409；reset 排队">运行中</button></div>' +
    '<span class="sp"></span>' +
    '<span class="lbl">动作</span>' +
    '<button data-ctl="handoff" title="工具 control.handoff：写一条 pi.reset，run 继续">⇢ 工具 handoff</button>' +
    '<button data-ctl="reset" title="POST /reset（带交接说明）；忙时排队">◫ 重置上下文</button>' +
    '<button data-ctl="flush" title="让当前工具轮结束：排队中的 reset 落地">⏎ 结束这一轮</button>' +
    '<button data-ctl="restore-all" title="restore 所有条目级排除（reset 段不动）">↺ 恢复全部排除</button>' +
    '<button data-ctl="audit" aria-pressed="true" title="显示 pi.context-edit 审计行">审计 entry</button>' +
    '<button data-ctl="reset-scene" title="本方案回到初始状态">↺ 重置本方案</button>' +
    '<button data-ctl="selftest" title="跑引擎自检（也可 ?selftest=1）">✓ 自检</button>' +
    '<div class="read" id="read">' +
    '<span>方案 <b id="rScene">01</b></span>' +
    '<span>起点 <b id="rStart">#20</b></span>' +
    '<span>在上下文 <b id="rCtx">8</b></span>' +
    '<span>已排除 <b id="rEx">5</b></span>' +
    '<span>reset 前 <b id="rRes">4</b></span>' +
    '<span>状态 <b id="rState" class="st">空闲</b></span>' +
    '</div></div>' +
    '<p class="hintline">三步验所有语义：① 任一方案里挑一条 / 勾几条 → 看目录列的<b>灰带与合并</b>；② 点控制条「⇢ 工具 handoff」或「◫ 重置上下文」→ 看<b>边界 + 整段全灰</b>；③ 切「运行中」再排除 → <b>409 不排队</b>（reset 则排队，点「⏎ 结束这一轮」落地）；切 <code>contextExclusions false</code> → 入口灰、理由「服务端未声明这个功能」。键盘：<kbd>/</kbd> 打开 07 的面板，<kbd>esc</kbd> 关闭浮层。直达某面（评审）：<code>?scene=s07&amp;open=palette</code>，<code>open</code> 可取 palette / panel / drawer / tray / range / stacks / more / reset / handoff / caps-off / busy。</p>';
}

function switcher() {
  return '<div class="switcher" role="tablist" aria-label="方案">' + SCENES.map((sc, i) =>
    '<button role="tab" data-go="' + sc.key + '" aria-selected="' + (i === 0) + '"><span class="no">' + sc.no + '</span>' +
    '<span class="name">' + esc(sc.name) + '</span><span class="intent">' + esc(sc.intent) + '</span></button>').join('') + '</div>';
}

function sceneShell(sc) {
  return '<section class="scene' + (sc.key === activeKey ? ' on' : '') + '" id="' + sc.key + '">' +
    '<div class="cap"><div class="cap-h"><span class="no">' + sc.no + '</span><h2>' + esc(sc.name) + '</h2>' +
    '<span class="tag">' + esc(sc.tag) + '</span></div>' +
    '<p class="cap-p"><b>想干什么：</b>' + sc.why + '</p>' +
    '<p class="cap-where">' + esc(sc.where) + '</p>' +
    '<ul class="chips">' + sc.chips.map((c, i) => '<li class="' + (i === sc.hot ? 'hot' : '') + '">' + esc(c) + '</li>').join('') + '</ul></div>' +
    '<div class="stage"><div class="win" id="win-' + sc.key + '"></div></div>' +
    '<div class="plays">' + sc.steps.map((t, i) =>
      '<div class="play"><h3><span class="n">' + (i + 1) + '</span>' + ['单条 / 批量', '灰化与合并', 'reset / handoff / 409'][i] + '</h3><ol><li>' + t + '</li></ol></div>').join('') + '</div>' +
    '</section>';
}

function buildPage() {
  const app = document.getElementById('app');
  app.innerHTML = pageHeader() + controlBar() + legend() + switcher() + '<div id="scenes">' + SCENES.map(sceneShell).join('') + '</div>';
  SCENES.forEach(sc => renderScene(sc.key));
  syncControls();
}

function syncControls() {
  const st = STATES[activeKey], sc = SCENES.find(s => s.key === activeKey), s = Engine.stats(st);
  const setP = (sel, attr, val) => document.querySelectorAll(sel + ' button').forEach(b => {
    if (b.dataset[attr] != null) b.setAttribute('aria-pressed', String(b.dataset[attr] == String(val)));
  });
  setP('#segCap', 'cap', st.cap ? 1 : 0);
  setP('#segBusy', 'busy', st.busy ? 1 : 0);
  const aud = document.querySelector('[data-ctl="audit"]'); if (aud) aud.setAttribute('aria-pressed', String(st.auditShown));
  const q = id => document.getElementById(id);
  if (q('rScene')) q('rScene').textContent = sc.no + ' ' + sc.name;
  if (q('rStart')) q('rStart').textContent = '#' + st.contextStart;
  if (q('rCtx')) q('rCtx').textContent = s.ctxCount;
  if (q('rEx')) q('rEx').textContent = s.excludedCount;
  if (q('rRes')) q('rRes').textContent = s.resetCount;
  if (q('rState')) {
    const el = q('rState');
    el.textContent = st.busy ? (st.queuedReset ? '运行中 · reset 排队' : '运行中') : (st.queuedReset ? 'reset 排队' : '空闲');
    el.className = 'st ' + (st.busy ? 'warn' : 'st');
  }
  document.querySelectorAll('.switcher button').forEach(b => b.setAttribute('aria-selected', String(b.dataset.go === activeKey)));
}

function switchScene(key) {
  activeKey = key;
  document.querySelectorAll('.scene').forEach(sec => sec.classList.toggle('on', sec.id === key));
  renderScene(key);
  syncControls();
}

function wire() {
  const scenes = document.getElementById('scenes');
  scenes.addEventListener('click', e => {
    const el = e.target.closest('[data-act]');
    if (!el) return;
    const sec = el.closest('.scene'); if (!sec) return;
    if (el.tagName === 'INPUT') return; // switch 走 change
    e.preventDefault();
    handleAct(sec.id, el.dataset.act, el.dataset, el);
  });
  scenes.addEventListener('change', e => {
    const el = e.target.closest('input[data-act]');
    if (!el) return;
    const sec = el.closest('.scene'); if (!sec) return;
    handleAct(sec.id, el.dataset.act, el.dataset, el);
  });
  scenes.addEventListener('input', e => {
    const el = e.target.closest('input[data-act="pal-q"]');
    if (!el) return;
    const sec = el.closest('.scene'); if (!sec) return;
    const st = STATES[sec.id];
    st.palette.q = el.value; st.palette.focus = true;
    const q = st.palette.q.toLowerCase();
    sec.querySelectorAll('.palette .prow').forEach(row => {
      const t = (row.querySelector('.t') || {}).textContent || '';
      row.style.display = (!q || t.toLowerCase().includes(q) || ('r' + row.dataset.no).includes(q)) ? '' : 'none';
    });
  });
  document.querySelectorAll('.switcher button').forEach(b => b.addEventListener('click', () => switchScene(b.dataset.go)));
  const dbar = document.querySelector('.dbar');
  dbar.addEventListener('click', e => {
    const el = e.target.closest('button'); if (!el) return;
    const st = STATES[activeKey], s = Engine.stats(st);
    if (el.dataset.cap != null) {
      st.cap = el.dataset.cap === '1';
      if (!st.cap) { st.sel.clear(); st.tray.clear(); }
      toast(st, st.cap ? '引擎声明 contextExclusions: true' : '声明 false：所有排除入口灰（不靠 404 猜）', st.cap ? 'ok' : 'bad', st.cap ? '' : '服务端未声明这个功能');
      renderScene(activeKey); syncControls(); return;
    }
    if (el.dataset.busy != null) {
      st.busy = el.dataset.busy === '1';
      toast(st, st.busy ? 'pi.live.run 非 null：排除 → 409（不排队），reset → 排队' : '本轮结束：排除恢复可用', st.busy ? 'warn' : 'ok');
      renderScene(activeKey); syncControls(); return;
    }
    const ctl = el.dataset.ctl;
    if (ctl === 'handoff') {
      const res = Engine.reset(st, { auto: true, handoff: AUTO_HANDOFF });
      applyRes(st, res);
      if (!res.queued) st.chatFrom = Math.max(0, s.rounds.length - 2);
      renderScene(activeKey); syncControls();
    } else if (ctl === 'reset') {
      const res = Engine.reset(st, { handoff: MANUAL_HANDOFF });
      applyRes(st, res);
      if (!res.queued) st.chatFrom = Math.max(0, s.rounds.length - 2);
      renderScene(activeKey); syncControls();
    } else if (ctl === 'flush') {
      const res = Engine.flushQueuedReset(st);
      if (res) { st.chatFrom = Math.max(0, s.rounds.length - 2); applyRes(st, res); }
      else toast(st, '没有排队的 reset', '');
      renderScene(activeKey); syncControls();
    } else if (ctl === 'restore-all') {
      const ids = restoreAllIds(st);
      if (!ids.length) { toast(st, '没有条目级排除（reset 段不算）', ''); }
      else { const res = Engine.restore(st, ids); res.verb = 'restore'; applyRes(st, res, { clearSel: true }); }
      renderScene(activeKey); syncControls();
    } else if (ctl === 'audit') {
      st.auditShown = !st.auditShown;
      document.querySelector('[data-ctl="audit"]').setAttribute('aria-pressed', String(st.auditShown));
      renderScene(activeKey); syncControls();
    } else if (ctl === 'reset-scene') {
      const fresh = Engine.freshState(); fresh.__key = activeKey;
      STATES[activeKey] = fresh;
      renderScene(activeKey); syncControls();
      toast(fresh, '本方案已回到初始状态', '');
    } else if (ctl === 'selftest') {
      runSelfCheck();
    }
  });
  document.addEventListener('keydown', e => {
    const st = STATES[activeKey];
    const typing = /input|textarea/i.test(e.target.tagName || '');
    if (st.palette.open) {
      const list = Engine.stats(st).rounds.filter(r => !st.palette.q || r.title.toLowerCase().includes(st.palette.q.toLowerCase()) || ('r' + r.no).includes(st.palette.q.toLowerCase()));
      if (e.key === 'Escape') { e.preventDefault(); st.palette.open = false; renderScene(activeKey); return; }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        const n = list.length || 1;
        st.palette.cursor = ((st.palette.cursor || 0) + (e.key === 'ArrowDown' ? 1 : -1) + n) % n;
        st.palette.focus = false; renderScene(activeKey); return;
      }
      if (e.key === ' ') {
        e.preventDefault();
        const r = list[st.palette.cursor || 0]; if (r) handleAct(activeKey, 'pal-row', { no: String(r.no) });
        return;
      }
      if (e.key === 'Enter') {
        e.preventDefault();
        if (!st.cap) { toast(st, '入口灰：服务端未声明这个功能', 'bad', 'contextExclusions=false'); renderScene(activeKey); return; }
        handleAct(activeKey, 'pal-apply'); return;
      }
      if (!typing && e.key === '/') { e.preventDefault(); return; }
      return;
    }
    if (e.key === 'Escape') {
      if (st.sel.size) { st.sel.clear(); st.range = null; renderScene(activeKey); syncControls(); }
      if (st.panelOpen) { st.panelOpen = false; renderScene(activeKey); }
      return;
    }
    if (e.key === '/' && activeKey === 's07' && !typing) {
      e.preventDefault(); handleAct(activeKey, 'pal-toggle'); return;
    }
    if (e.key === '/' && !typing && activeKey === 's01') {
      e.preventDefault(); handleAct(activeKey, 'multi-toggle'); return;
    }
  });
}

/* ═════════════════════════ 自检（?selftest=1 或控制条「✓ 自检」） ═════════════════════════ */
function runSelfCheck() {
  const out = [];
  let bad = 0;
  const chk = (name, cond, extra) => {
    if (!cond) bad++;
    out.push((cond ? 'PASS ' : 'FAIL ') + name + (extra ? '  [' + extra + ']' : ''));
  };
  const bandCauses = s => s.bands.map(b => b.cause).join(',');
  const bandSizes = s => s.bands.map(b => b.rounds.length).join(',');

  // 1 初始态：#94 派生量
  let st = Engine.freshState(), s = Engine.stats(st);
  chk('初始两条灰带（reset 2 轮 / excluded 2 轮）', s.bands.length === 2 && bandCauses(s) === 'reset,excluded' && bandSizes(s) === '2,2', bandCauses(s) + ' ' + bandSizes(s));
  chk('部分排除：第 5 轮不整轮灰，只报 1 条', s.rounds[4].gray === null && s.rounds[4].excludedCount === 1, 'gray=' + s.rounds[4].gray);
  chk('计数：在上下文 8 · 已排除 5 · reset 前 4', s.ctxCount === 8 && s.excludedCount === 5 && s.resetCount === 4, s.ctxCount + '/' + s.excludedCount + '/' + s.resetCount);

  // 2 连续同成因合并（跨轮）
  st = Engine.freshState();
  Engine.exclude(st, roundEntries(3));
  Engine.exclude(st, roundEntries(4));
  s = Engine.stats(st);
  // R3/R4 与 R6/R7 之间隔着 R5（部分灰，不是灰轮）→ 先是两条新带
  let b = s.bands.find(x => x.cause === 'excluded' && x.rounds.some(r => r.no === 3));
  chk('R3+R4 合并为 1 条带（2 轮）', b && b.rounds.length === 2 && b.rounds[1].no === 4, b ? b.rounds.map(r => r.no).join('+') : 'none');
  Engine.exclude(st, [31]); // R5 剩下那条也排除 → R3..R7 连续同成因
  s = Engine.stats(st);
  b = s.bands.filter(x => x.cause === 'excluded');
  chk('补齐 R5 后 R3–R7 合并成一条 5 轮的带', b.length === 1 && b[0].rounds.length === 5, b.map(x => x.rounds.length).join(','));

  // 3 两种成因不合并（相邻也不同段）
  st = Engine.freshState();
  Engine.exclude(st, roundEntries(3)); // R3 紧挨 reset 段（R1,R2）
  s = Engine.stats(st);
  chk('reset 带与 excluded 带相邻但不合并', s.bands.length === 3 && bandCauses(s) === 'reset,excluded,excluded', bandCauses(s));
  chk('成因不同 → 段号不同', s.rounds[1].segment !== s.rounds[2].segment, s.rounds[1].segment + '/' + s.rounds[2].segment);

  // 4 restore 断段 / 回原位
  st = Engine.freshState();
  let r = Engine.restore(st, [37]);
  s = Engine.stats(st);
  chk('restore 一轮里的一条 → 该轮变部分灰、不再整轮灰', r.ok && s.rounds[5].gray === null && s.rounds[5].excludedCount === 1, 'gray=' + s.rounds[5].gray);
  chk('restore 后相邻灰带裂开（R6 变部分灰，R7 独立 1 轮）',
    s.bands.filter(x => x.cause === 'excluded').length === 1 && s.bands.filter(x => x.cause === 'excluded')[0].rounds[0].no === 7, bandSizes(s));
  chk('restore 不改顺序（第 6、7 轮还在原位）', s.rounds[5].no === 6 && s.rounds[6].no === 7, s.rounds.map(x => x.no).join(','));
  r = Engine.restore(st, [36, 37]);
  s = Engine.stats(st);
  chk('restore 第二轮的两条 → R7 那条带只剩 1 轮', s.bands.filter(x => x.cause === 'excluded').every(x => x.rounds[0].no === 7), bandSizes(s));

  // 5 忙时 409：不排队、不留锚、状态不变
  st = Engine.freshState(); st.busy = true;
  r = Engine.exclude(st, [21], 'ctx-busy-test');
  chk('忙时 exclude → 409', r.http === 409 && r.ok === false, 'http=' + r.http);
  chk('409 不排队、本地灰态不变、幂等锚不留', !st.excluded.has(21) && !st.seen.has('ctx-busy-test') && !st.queuedReset, '');
  r = Engine.restore(st, [32], 'ctx-busy-restore');
  chk('忙时 restore → 409', r.http === 409 && st.excluded.has(32), '');

  // 6 能力声明关：入口灰，不发请求
  st = Engine.freshState(); st.cap = false;
  r = Engine.exclude(st, [21]);
  chk('contextExclusions=false → 入口灰', r.http === 'disabled' && !st.excluded.has(21), String(r.http));

  // 7 工具调用组半选 → 400 + gaps
  st = Engine.freshState();
  r = Engine.exclude(st, [27]);
  chk('只选 toolCall 一半 → 400 + gaps', r.http === 400 && r.gaps && r.gaps[0].callId === 'call-7' && r.gaps[0].missingEntryId === 28, JSON.stringify(r.gaps));
  r = Engine.exclude(st, [27, 28]);
  chk('同批整组 → 200，两条一起进一条审计', r.http === 200 && st.excluded.has(27) && st.excluded.has(28) && st.excludedBy.get(27) === st.excludedBy.get(28), String(r.http));

  // 8 restore 一个没被排除的目标 → 400
  st = Engine.freshState();
  r = Engine.restore(st, [21]);
  chk('restore 未排除的目标 → 400', r.http === 400 && /没被排除/.test(r.body.error), r.body.error);

  // 9 entryId 0：全在排除里 → 不铸 entry
  st = Engine.freshState();
  const n0 = st.audits.length;
  r = Engine.exclude(st, [32]);
  chk('重复排除 → entryId 0、不新增审计', r.http === 200 && r.body.entryId === 0 && st.audits.length === n0, 'entryId=' + r.body.entryId);

  // 10 幂等：同 requestId 重放原样返回第一次
  st = Engine.freshState();
  const r1 = Engine.exclude(st, [21], 'ctx-aaaa');
  const r2 = Engine.exclude(st, [44], 'ctx-aaaa');
  chk('同 requestId 重放 → 同一 entryId、目标不变', r2.replay === true && r2.body.entryId === r1.body.entryId && r1.entryIds !== r2.body.entryIds && !st.excluded.has(44), 'entryId=' + r2.body.entryId);

  // 11 reset：忙时排队 → 边界落地后整段 reset 灰
  st = Engine.freshState(); st.busy = true;
  r = Engine.reset(st, { handoff: '交接：先收入口灰态' });
  chk('忙时 reset → 202 queued，不改起点', r.queued === true && st.contextStart === 20 && !!st.queuedReset, 'status=' + r.body.status);
  r = Engine.flushQueuedReset(st);
  s = Engine.stats(st);
  chk('工具轮结束 → reset 落地、旧轮全灰（1 条 reset 带 / 8 轮）', r.http === 200 && s.bands.length === 1 && s.bands[0].cause === 'reset' && s.bands[0].rounds.length === 8, bandCauses(s) + ' ' + bandSizes(s));
  chk('reset 之后 excluded 计数不动（灰因变 reset，不混称）', s.excludedCount === 0 && s.resetCount === 17, s.excludedCount + '/' + s.resetCount);
  chk('reset 落地后 busy 结束（本轮以 reset 结算）', st.busy === false, '');

  // 12 工具 handoff：忙时也立即落地，run 继续
  st = Engine.freshState(); st.busy = true;
  r = Engine.reset(st, { auto: true, handoff: '交接：接着修目录合并' });
  s = Engine.stats(st);
  chk('工具 handoff 忙时立即落地', r.http === 200 && st.contextStart > 20, 'start=' + st.contextStart);
  chk('handoff 后 run 继续（busy 仍为 true）', st.busy === true, '');
  chk('handoff 写明「由工具交接触发」', st.audits.some(a => a.kind === 'reset' && a.auto && a.id === st.contextStart), '');

  // 13 全部排除 → nothing_to_answer
  st = Engine.freshState();
  Engine.exclude(st, Engine.stats(st).entries.filter(e => !e.cause).map(e => e.id));
  s = Engine.stats(st);
  chk('全部排除 → 在上下文 0 条（nothing_to_answer 的前提）', s.ctxCount === 0, 'ctx=' + s.ctxCount);
  chk('全部排除后仍分两条带（reset / excluded）', s.bands.length === 2 && bandCauses(s) === 'reset,excluded', bandCauses(s));

  // 14 DOM：十套都真的画出来了
  const secs = Array.from(document.querySelectorAll('.scene'));
  chk('十个方案都在页面上', secs.length === 10, String(secs.length));
  chk('每套都有四栏骨架（.rail/.list/.navcol/.chat 或 .split）',
    secs.every(sec => sec.querySelector('.rail') && sec.querySelector('.list') && sec.querySelector('.navcol') &&
      (sec.querySelector('.chat') || sec.querySelector('.split'))), '');
  chk('每套的目录列都至少 2 条灰带（reset + excluded）', secs.every(sec => sec.querySelectorAll('.nav-band, .stack').length >= 2), '');
  chk('每套都有三条可走流程', secs.every(sec => sec.querySelectorAll('.play').length === 3), '');
  chk('切换器 10 个按钮', document.querySelectorAll('.switcher button').length === 10, '');
  const overflow = [];
  SCENES.forEach(sc => {
    switchScene(sc.key);
    const w = document.querySelector('#win-' + sc.key);
    const wr = w.getBoundingClientRect();
    let worst = null;
    w.querySelectorAll('*').forEach(el => {
      const r = el.getBoundingClientRect();
      if (r.width && r.right > wr.right + 1) {
        const dx = r.right - wr.right;
        if (!worst || dx > worst.dx) worst = { dx, tag: el.tagName + '.' + (el.getAttribute('class') || '') + ' parent=' + (el.parentElement ? el.parentElement.className : ''), txt: (el.outerHTML || '').slice(0, 110) };
      }
    });
    if (worst) overflow.push(sc.no + ':' + worst.dx.toFixed(1) + 'px ' + worst.tag + ' ' + worst.txt);
  });
  chk('十套窗口都不横向溢出', overflow.length === 0, overflow.join(' | '));
  chk('页面不横向溢出', document.documentElement.scrollWidth <= 1404, String(document.documentElement.scrollWidth));
  switchScene('s01');

  // 15 真点击：01 勾两轮 → 底部排除 → 目录列出现新灰带
  switchScene('s01');
  const s01 = document.querySelector('#s01');
  s01.querySelector('[data-act="multi-toggle"]').click();
  s01.querySelector('[data-act="select-round"][data-no="3"]').click();
  chk('点「选择」+ 勾第 3 轮 → 选中 2 条', STATES.s01.sel.size === 2, String(STATES.s01.sel.size));
  s01.querySelector('[data-act="sel-exclude"]').click();
  chk('底部「排除所选」→ 请求 200、两条进同一审计',
    STATES.s01.last.http === 200 && STATES.s01.excluded.has(21) && STATES.s01.excludedBy.get(21) === STATES.s01.excludedBy.get(22), '');
  chk('目录列当场变成 3 条灰带（新带 1 轮）',
    Array.from(s01.querySelectorAll('.nav-band')).filter(b => !b.classList.contains('c-reset')).length >= 2, '');

  // 16 能力关：点排除不发请求
  switchScene('s01');
  document.querySelector('[data-cap="0"]').click();
  const before = Array.from(STATES.s01.excluded).join(',');
  const capBtn = s01.querySelector('[data-act="exclude-round"][data-no="4"]');
  capBtn.click();
  chk('cap=false → ⊘ 直接 disabled（不挂点击），灰态不变',
    capBtn.disabled && Array.from(STATES.s01.excluded).join(',') === before, '');
  document.querySelector('[data-cap="1"]').click();

  // 17 忙时 reset 排队（真点击控制条）
  switchScene('s01');
  document.querySelector('[data-ctl="reset-scene"]').click();
  document.querySelector('[data-busy="1"]').click();
  document.querySelector('[data-ctl="reset"]').click();
  chk('运行中点「重置上下文」→ queued 提示，起点不变', STATES.s01.last.queued === true && STATES.s01.contextStart === 20 && !!document.querySelector('#win-s01 .notice'), '');
  document.querySelector('[data-ctl="flush"]').click();
  chk('点「结束这一轮」→ reset 落地、整段变灰', STATES.s01.contextStart > 20 &&
    Array.from(document.querySelectorAll('#win-s01 .nav-band')).some(b => b.classList.contains('c-reset')), '');

  // 18 05 区间：两点成段 → 一次排除（灰带自动展开，端点能落在带里）
  switchScene('s05');
  document.querySelector('[data-ctl="reset-scene"]').click();
  const s05 = document.querySelector('#s05');
  s05.querySelector('[data-act="range-toggle"]').click();
  s05.querySelector('[data-act="nav-row"][data-no="3"]').click();
  s05.querySelector('[data-act="nav-row"][data-no="6"]').click();
  chk('05 点起点 + 终点 → 底部报「第 3–6 轮 · 9 条」',
    /第 3–6 轮/.test(s05.querySelector('.nav-foot').textContent) && /9 条/.test(s05.querySelector('.nav-foot').textContent),
    s05.querySelector('.nav-foot').textContent.replace(/\s+/g, ' ').slice(0, 40));
  s05.querySelector('[data-act="range-apply"]').click();
  const b05 = Engine.stats(STATES.s05).bands.filter(b => b.cause === 'excluded');
  chk('05 一次排除一段 → R3–R7 合并成一条 5 轮的带', b05.length === 1 && b05[0].rounds.length === 5, b05.map(b => b.rounds.length).join(','));

  // 19 06 托盘：先攒两条，再一次性提交
  switchScene('s06');
  document.querySelector('[data-ctl="reset-scene"]').click();
  const s06 = document.querySelector('#s06');
  s06.querySelector('[data-act="tray-add"][data-no="3"]').click();
  s06.querySelector('[data-act="tray-add"][data-no="5"]').click();
  chk('06 两条进托盘（2 轮 · 4 条）', STATES.s06.tray.size === 4 && /2 轮 · 4 条/.test(s06.querySelector('.tray').textContent), '');
  const trayTok = s06.querySelector('.tray .th .tok').textContent;
  s06.querySelector('[data-act="tray-apply"]').click();
  chk('06 一次提交 → 一条审计、托盘清空、目录列出灰带',
    STATES.s06.last.http === 200 && STATES.s06.audits.filter(a => a.kind === 'context-edit').length === 3 &&
    STATES.s06.tray.size === 0 &&
    Engine.stats(STATES.s06).bands.length === 3 &&
    Engine.stats(STATES.s06).bands.some(b => b.cause === 'excluded' && b.rounds.length === 3),
    'bands=' + Engine.stats(STATES.s06).bands.map(b => b.cause + ':' + b.rounds.length).join('|') +
    ' audits=' + STATES.s06.audits.filter(a => a.kind === 'context-edit').length + ' tray=' + STATES.s06.tray.size);

  // 20 07 面板：勾一轮 → ↵ 提交
  switchScene('s07');
  document.querySelector('[data-ctl="reset-scene"]').click();
  const s07 = document.querySelector('#s07');
  s07.querySelector('[data-act="pal-toggle"]').click();
  chk('07 面板打开（列出 8 轮）', !!s07.querySelector('.palette') && s07.querySelectorAll('.palette .prow').length === 8, '');
  s07.querySelector('[data-act="pal-row"][data-no="3"]').click();
  s07.querySelector('[data-act="pal-apply"]').click();
  chk('07 ↵ 提交 → 第 3 轮灰、面板关闭', STATES.s07.excluded.has(21) && !s07.querySelector('.palette'), '');

  // 21 08 封存堆：整堆勾选 → 恢复所选
  switchScene('s08');
  document.querySelector('[data-ctl="reset-scene"]').click();
  const s08 = document.querySelector('#s08');
  const b08 = Engine.stats(STATES.s08).bands.find(b => b.cause === 'excluded');
  s08.querySelector('[data-act="select-stack"][data-seg="' + b08.seg + '"]').click();
  chk('08 点堆头勾整堆 → 底部出现「恢复所选」', /恢复所选/.test(s08.querySelector('.nav-foot').textContent), '');
  s08.querySelector('[data-act="sel-restore"]').click();
  chk('08 整堆 restore → 那 4 条回来，只剩第 5 轮的部分排除',
    Engine.stats(STATES.s08).excludedCount === 1 && Engine.stats(STATES.s08).resetCount === 4 &&
    Engine.stats(STATES.s08).rounds[4].excludedCount === 1, 'ex=' + Engine.stats(STATES.s08).excludedCount);

  // 22 03 眼睛：点一下即灰、再点回来；忙时 409 不预演成功
  switchScene('s03');
  document.querySelector('[data-ctl="reset-scene"]').click();
  const s03 = document.querySelector('#s03');
  s03.querySelector('[data-act="round-toggle"][data-no="3"]').click();
  chk('03 点眼睛 → 第 3 轮当场灰（1 条 1 轮的带）',
    STATES.s03.excluded.has(21) && Engine.stats(STATES.s03).rounds[2].gray === 'excluded', '');
  s03.querySelector('[data-act="round-toggle"][data-no="3"]').click();
  chk('03 再点眼睛 → 回到上下文', !STATES.s03.excluded.has(21), '');
  document.querySelector('[data-busy="1"]').click();
  s03.querySelector('[data-act="round-toggle"][data-no="4"]').click();
  chk('03 忙时点眼睛 → 409，开关不先改', STATES.s03.last.http === 409 && !STATES.s03.excluded.has(26), '');
  document.querySelector('[data-busy="0"]').click();

  // 23 09 对照：左勾 → 右少；右点 → 左回
  switchScene('s09');
  document.querySelector('[data-ctl="reset-scene"]').click();
  const s09 = document.querySelector('#s09');
  const ctxBefore = Engine.stats(STATES.s09).ctxCount;
  s09.querySelector('[data-act="select-entry"][data-id="21"]').click();
  s09.querySelector('[data-act="sel-exclude"]').click();
  chk('09 左栏排除一条 → 右栏「模型上下文」少一条',
    Engine.stats(STATES.s09).ctxCount === ctxBefore - 1 && STATES.s09.excluded.has(21), '');
  s09.querySelector('[data-act="exclude-entry"][data-id="22"]').click();
  chk('09 点右栏条目「拿掉」→ 再少一条', Engine.stats(STATES.s09).ctxCount === ctxBefore - 2, '');

  // 24 10 收件箱：全部恢复只恢复条目级排除
  switchScene('s10');
  document.querySelector('[data-ctl="reset-scene"]').click();
  document.querySelector('#win-s10 [data-act="open-drawer"]').click();
  const s10 = document.querySelector('#s10');
  s10.querySelector('[data-act="inbox-restore-all"]').click();
  const st10 = Engine.stats(STATES.s10);
  chk('10 收件箱全部恢复 → 只有条目级灰清零，reset 段还在',
    st10.excludedCount === 0 && st10.resetCount === 4 && st10.bands.length === 1, st10.excludedCount + '/' + st10.resetCount + '/' + st10.bands.length);

  // 25 能力关闭：04 的「移除」、06 的提交都灰掉
  switchScene('s04');
  document.querySelector('[data-ctl="reset-scene"]').click();
  document.querySelector('[data-cap="0"]').click();
  chk('04 能力关闭 → 清单「移除」按钮 disabled',
    Array.from(document.querySelectorAll('#win-s04 [data-act="exclude-round"]')).every(b => b.disabled), '');
  document.querySelector('[data-cap="1"]').click();

  // 26 02 工具组半选：400 + gaps（走 UI 的排除按钮）
  switchScene('s02');
  document.querySelector('[data-ctl="reset-scene"]').click();
  handleAct('s02', 'select-entry', { id: '27' });
  handleAct('s02', 'sel-exclude');
  chk('02 只选 toolCall 一半 → 400 + gaps（UI 里看得见）',
    STATES.s02.last.http === 400 && STATES.s02.last.gaps && !!document.querySelector('#win-s02 .receipt .gap'), '');

  // 收尾：十套都回到干净的初始态
  SCENES.forEach(sc => {
    const f = Engine.freshState(); f.__key = sc.key; STATES[sc.key] = f;
    renderScene(sc.key);
  });
  switchScene('s01');

  const pre = document.createElement('pre');
  pre.className = 'selftest';
  const failed = out.filter(l => l.startsWith('FAIL'));
  pre.textContent = out.join('\n') + '\n\n' + (bad ? 'FAILED · ' + bad + ' 条' : '全部 ' + out.length + ' 条 PASS');
  const old = document.querySelector('.dbar pre.selftest'); if (old) old.remove();
  document.querySelector('.dbar').appendChild(pre);
  window.__selftest = { bad, total: out.length, lines: out, failed };
  return window.__selftest;
}

/* ═════════════════════════ 启动 ═════════════════════════ */
window.__A6R = { Engine, DATA, SCENES, STATES, handleAct, renderScene, runSelfCheck };
buildPage();
wire();
// 直达某个方案（评审 / 截图）：?scene=s07
const __p = new URLSearchParams(location.search);
if (__p.get('scene') && STATES[__p.get('scene')]) switchScene(__p.get('scene'));
// 直达某一种操作面（评审 / 截图）：?scene=s07&open=palette
if (__p.get('scroll') === '0') window.__noScroll = true;
const __open = __p.get('open');
if (__open) {
  const st = STATES[activeKey];
  const s = Engine.stats(st);
  if (__open === 'palette') { st.palette.open = true; st.palette.focus = false; }
  if (__open === 'panel') st.panelOpen = true;
  if (__open === 'drawer') st.drawer = true;
  if (__open === 'tray') { roundEntries(3).concat(roundEntries(5)).forEach(id => st.tray.add(id)); }
  if (__open === 'multi') { st.multi = true; roundEntries(3).concat(roundEntries(4)).forEach(id => st.sel.add(id)); }
  if (__open === 'sel') { roundEntries(8).concat([31]).forEach(id => st.sel.add(id)); }
  if (__open === 'range') { st.rangeMode = true; st.range = { a: 3, b: 6 }; }
  if (__open === 'stacks') s.bands.forEach(b => st.expanded.add('stack:' + b.seg));
  if (__open === 'more') st.chatFrom = 0;
  if (__open === 'tool') st.toolOpen = true;
  if (__open === 'busy') st.busy = true;
  if (__open === 'caps-off') { st.cap = false; }
  if (__open === 'reset') { Engine.reset(st, { handoff: MANUAL_HANDOFF }); st.chatFrom = Math.max(0, s.rounds.length - 2); }
  if (__open === 'handoff') { Engine.reset(st, { auto: true, handoff: AUTO_HANDOFF }); st.chatFrom = Math.max(0, s.rounds.length - 2); }
  if (__open === 'empty') {
    Engine.exclude(st, s.entries.filter(e => !e.cause).map(e => e.id));
  }
  renderScene(activeKey);
  syncControls();
  const anchor = __p.get('anchor');
  if (anchor) {
    const el = document.querySelector('#win-' + activeKey + ' [data-entry="' + anchor + '"]');
    if (el) el.scrollIntoView({ block: 'start' });
  }
}
if (__p.get('selftest') === '1') runSelfCheck();

})();
