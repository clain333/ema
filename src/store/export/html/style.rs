//! Stylesheet for the standalone HTML export.

pub(super) const STYLE: &str = r#"
:root {
  --bg: #f5f6f8; --panel: #ffffff; --text: #1f2328; --muted: #667085;
  --edge: #d8dee8; --accent: #2563eb; --accent-bg: #eff6ff;
  --ok: #157f3b; --ok-bg: #e9f9ef; --err: #b42318; --err-bg: #fef3f2;
  --warn: #8a5a00; --warn-bg: #fff7e6; --code: #f3f4f6;
  --think: #6b4fbb; --think-bg: #f5f2ff;
  --mono: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #0f1115; --panel: #171a21; --text: #e6e9ef; --muted: #9aa4b2;
    --edge: #2a303b; --accent: #7aa2ff; --accent-bg: #1a2540;
    --ok: #5ed68c; --ok-bg: #143020; --err: #ff8a80; --err-bg: #351b1b;
    --warn: #e3b341; --warn-bg: #322815; --code: #11151c;
    --think: #b9a3ff; --think-bg: #231d38;
  }
}
* { box-sizing: border-box; }
body {
  margin: 0; background: var(--bg); color: var(--text);
  font: 15px/1.65 -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC",
    "Microsoft YaHei", sans-serif;
}
.page { max-width: 980px; margin: 0 auto; padding: 36px 20px 64px; }
.hero { margin-bottom: 28px; }
.kicker { margin: 0 0 4px; color: var(--accent); font-size: 12px; font-weight: 700; letter-spacing: .08em; }
h1 { margin: 0 0 12px; font-size: 26px; line-height: 1.3; overflow-wrap: anywhere; }
.meta { display: flex; flex-wrap: wrap; gap: 6px 16px; color: var(--muted); font-size: 12px; }
.meta code, .divider code { font-family: var(--mono); color: var(--text); }
.timeline { list-style: none; margin: 0; padding: 0; display: grid; gap: 14px; }
.event { margin: 0; min-width: 0; }
.card {
  background: var(--panel); border: 1px solid var(--edge); border-radius: 12px;
  padding: 14px 16px; box-shadow: 0 1px 2px rgba(15, 23, 42, .04);
}
.card.user { border-left: 4px solid var(--accent); }
.card.assistant { border-left: 4px solid var(--ok); }
.card.system { border-left: 4px solid var(--muted); }
.card.tool { border-left: 4px solid var(--warn); }
.card-head { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 8px; }
.role { font-size: 13px; font-weight: 700; }
.card.user .role { color: var(--accent); }
.card.assistant .role { color: var(--ok); }
.card.system .role { color: var(--muted); }
.card.tool .role { color: var(--warn); }
time { color: var(--muted); font-size: 12px; white-space: nowrap; }
.card-body { display: grid; gap: 10px; min-width: 0; }
.text { white-space: pre-wrap; overflow-wrap: anywhere; }
.thinking {
  border: 1px solid var(--edge); border-radius: 8px; background: var(--think-bg);
  padding: 8px 10px; min-width: 0;
}
.thinking summary { cursor: pointer; color: var(--think); font-size: 13px; font-weight: 600; }
.thinking-body { margin-top: 6px; white-space: pre-wrap; overflow-wrap: anywhere; font-size: 14px; }
.tool { border: 1px solid var(--edge); border-radius: 10px; background: var(--panel); overflow: hidden; }
.tool-head {
  display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 9px 12px;
  background: var(--code); cursor: pointer;
}
.tool-name { font-family: var(--mono); font-size: 13px; font-weight: 700; }
.badge {
  display: inline-flex; align-items: center; padding: 2px 8px; border-radius: 999px;
  font-size: 11px; font-weight: 700;
}
.badge.ok { color: var(--ok); background: var(--ok-bg); }
.badge.error { color: var(--err); background: var(--err-bg); }
.badge.pending { color: var(--muted); background: var(--code); }
.tool-duration { margin-left: auto; color: var(--muted); font-size: 12px; }
.tool-body { display: grid; gap: 6px; padding: 10px 12px; min-width: 0; }
.tool-id, .tool-audit { color: var(--muted); font-size: 12px; overflow-wrap: anywhere; }
.tool-id code { font-family: var(--mono); }
.label { margin-top: 4px; color: var(--muted); font-size: 12px; font-weight: 700; }
pre.code {
  margin: 0; padding: 10px 12px; border-radius: 8px; background: var(--code);
  overflow: auto; max-height: 480px; white-space: pre-wrap; overflow-wrap: anywhere;
  font: 12.5px/1.55 var(--mono);
}
pre.code.is-error { background: var(--err-bg); }
.muted { color: var(--muted); font-size: 13px; }
.image { margin: 0; }
.image img {
  display: block; max-width: 100%; height: auto; border: 1px solid var(--edge);
  border-radius: 8px;
}
.usage {
  margin-top: 8px; padding-top: 6px; border-top: 1px dashed var(--edge);
  color: var(--muted); font-size: 12px;
}
.divider { padding: 2px 0; color: var(--muted); font-size: 12px; text-align: center; }
.notice { border-left: 4px solid var(--warn); }
.notice .card-head { margin-bottom: 4px; }
.notice .role { color: var(--warn); }
.footer { margin-top: 32px; color: var(--muted); font-size: 12px; text-align: center; }
details > summary { list-style: none; }
details > summary::-webkit-details-marker { display: none; }
@media print {
  body { background: #fff; }
  .page { max-width: none; padding: 0; }
  .card, .tool { box-shadow: none; break-inside: avoid; }
  pre.code { max-height: none; }
}
"#;
