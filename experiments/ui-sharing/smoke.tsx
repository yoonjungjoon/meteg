import type { Candidate, Approve } from "./contracts";
import "@xyflow/react/dist/style.css";
import "@xterm/xterm/css/xterm.css";

import { createRoot } from "react-dom/client";
import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ReactFlow } from "@xyflow/react";
import { MergeView } from "@codemirror/merge";
import { Terminal } from "@xterm/xterm";

const scope = document.createElement("div");
document.body.appendChild(scope);
let terminalText = "";
let chunks = -1;
const nodes = ["배정", "검사 A", "검사 B", "수락"].map((label, i) => ({
  id: String(i),
  position: { x: [0, 240, 240, 480][i]!, y: [48, 0, 96, 48][i]! },
  data: { label },
}));
const edges = [
  [0, 1],
  [0, 2],
  [1, 3],
  [2, 3],
].map(([a, b]) => ({ id: a + "-" + b, source: String(a), target: String(b) }));
const lines = Array.from({ length: 10000 }, (_, i) => "실행 기록 " + (i + 1));
function Probe() {
  const scroll = useRef<HTMLDivElement>(null);
  const diff = useRef<HTMLDivElement>(null);
  const terminal = useRef<HTMLDivElement>(null);
  const rows = useVirtualizer({
    count: lines.length,
    getScrollElement: () => scroll.current,
    estimateSize: () => 20,
    overscan: 5,
  });
  useEffect(() => {
    const view = new MergeView({
      parent: diff.current!,
      a: { doc: "if value:\n    yield value" },
      b: { doc: "if value is not None:\n    yield value" },
    });
    chunks = view.chunks.length;
    const term = new Terminal({ cols: 72, rows: 4 });
    term.open(terminal.current!);
    term.write("\x1b[32m작업자 디버깅 완료 0\x1b[0m", () => {
      terminalText =
        term.buffer.active.getLine(0)?.translateToString(true) ?? "";
    });
    const scrollTask = setTimeout(() => {
      rows.scrollToIndex(9999, { align: "end" });
    }, 140);
    return () => {
      clearTimeout(scrollTask);
      view.destroy();
      term.dispose();
    };
  }, []);
  return (
    <>
      <div style={{ width: "100%", height: 205 }}>
        <ReactFlow nodes={nodes} edges={edges} />
      </div>
      <div ref={scroll} style={{ height: 220, overflow: "auto" }}>
        <div style={{ height: rows.getTotalSize(), position: "relative" }}>
          {rows.getVirtualItems().map((r) => (
            <div
              data-log={r.index}
              key={r.index}
              style={{ position: "absolute", top: r.start, height: 20 }}
            >
              {lines[r.index]}
            </div>
          ))}
        </div>
      </div>
      <div ref={diff} />
      <div ref={terminal} />
    </>
  );
}
function Board() {
  const [candidate, setCandidate] = useState<Candidate | null>(null);
  const [response, setResponse] = useState<number | null>(null);
  useEffect(() => {
    const stream = new EventSource("/api/events");
    stream.onmessage = (e) => {
      const data: Candidate = JSON.parse(e.data);
      setCandidate(data);
    };
    return () => stream.close();
  }, []);
  async function approve() {
    // Deliberately keep sending v1 to exercise stale approval handling.
    const input: Approve = { id: "test-v1", expected_revision: 1 };
    const result = await fetch("/api/approve", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    });
    setResponse(result.status);
  }
  useEffect(() => {
    if (!candidate) return;
    const update = () => {
      const report = {
        nodes: document.querySelectorAll(".react-flow__node").length,
        edges: document.querySelectorAll(".react-flow__edge").length,
        logs: document.querySelectorAll("[data-log]").length,
        last: document.querySelector('[data-log="9999"]')?.textContent,
        editors: document.querySelectorAll(".cm-editor").length,
        chunks,
        terminalText,
        terminal: !!document.querySelector(".xterm-rows"),
      };
      if (!report.last || !terminalText || report.edges !== 4) return;
      document.title =
        "result:" + JSON.stringify({ ...candidate, response, ...report });
      return true;
    };
    if (update()) return;
    const timer = setInterval(() => {
      if (update()) clearInterval(timer);
    }, 150);
    return () => clearInterval(timer);
  }, [candidate, response]);
  return (
    <div>
      <button id="approve" disabled={!candidate} onClick={approve}>
        v1 승인 요청 전송
      </button>
      <span id="status">
        {candidate?.approved ? "승인됨" : "대기"} v{candidate?.revision}
      </span>
      <output>{response}</output>
    </div>
  );
}
createRoot(scope).render(
  <>
    <Board />
    <Probe />
  </>,
);
