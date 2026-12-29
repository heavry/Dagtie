(() => {
  "use strict";

  const TOKEN =
    document.querySelector('meta[name="dagtie-token"]')?.getAttribute("content") || "";
  const STORAGE_KEY = "dagtie.threads.v2";

  const I18N = {
    zh: {
      newThread: "新建对话",
      recent: "最近对话",
      noThreads: "暂无历史对话",
      dockMarket: "插件市场",
      dockAgents: "本机助手与团队",
      dockSettings: "设置与外观",
      greeting: "今天想一起做什么？",
      greetingSub: "直接选本机助手发消息，或切到多人团队生成协作方案",
      placeholder: "输入任务直接对话，或输入 / 呼出技能与快捷指令…",
      placeholderBusy: "当前任务正在运行，点击右侧按钮可随时优雅停止…",
      sendTip: "回车发送 · Shift+回车换行",
      confirmMode: "发前确认",
      autoMode: "本会话直发",
      singleRole: "单角色",
      multiStep: "多步骤协作",
      gitOk: "代码仓库",
      gitNo: "普通目录",
      switchFolder: "切换项目目录",
      readyFootnote: (n) => `本机已识别 ${n} 个助手 · 默认离线安全`,
      noAgentsFootnote: "未检测到本机助手 · 可在设置中安装官方适配器或配置在线模型",
      starters: [
        "帮我梳理当前项目的整体结构和核心文件",
        "检查当前仓库有没有潜在问题并给出改进建议",
        "帮我规划一个清晰的分步实现方案",
      ],
      sheetTabs: {
        marketplace: "插件市场",
        agents: "本机助手",
        teams: "团队与角色",
        appearance: "外观与壁纸",
        budget: "预算与体检",
        general: "通用设置",
      },
      kindLabels: {
        agent_adapter: "官方适配器",
        custom_agent: "自定义助手",
        team_pack: "团队蓝图",
        skill: "技能提示词",
        workflow: "协作流程",
        theme: "主题皮肤",
        local_plugin: "本机插件",
      },
      originLabels: { builtin: "内置离线", local: "本机导入", remote: "网络源" },
      cancel: "取消",
      confirm: "确认",
      save: "保存",
      delete: "删除",
      edit: "编辑",
      install: "安装",
      uninstall: "卸载",
      apply: "使用",
      export: "导出",
      copy: "复制",
      copied: "已复制",
      stop: "停止",
      retry: "重试",
    },
    en: {
      newThread: "New conversation",
      recent: "Recent",
      noThreads: "No conversations yet",
      dockMarket: "Marketplace",
      dockAgents: "Agents & Teams",
      dockSettings: "Settings",
      greeting: "What would you like to work on?",
      greetingSub: "Message a local agent directly, or pick a team for multi-step collaboration",
      placeholder: "Message an agent, or type / for skills and commands…",
      placeholderBusy: "A run is active — press Stop on the right to cancel gracefully…",
      sendTip: "Enter to send · Shift+Enter for newline",
      confirmMode: "Ask before run",
      autoMode: "Direct send",
      singleRole: "Single role",
      multiStep: "Multi-step",
      gitOk: "Git repo",
      gitNo: "Folder",
      switchFolder: "Switch project folder",
      readyFootnote: (n) => `${n} local agent(s) ready · Offline-safe by default`,
      noAgentsFootnote: "No local agents detected yet — install an official adapter or add an online team",
      starters: [
        "Summarize this repository's architecture and key files",
        "Review recent changes for edge cases and improvements",
        "Outline a clean step-by-step plan for a new feature",
      ],
      sheetTabs: {
        marketplace: "Marketplace",
        agents: "Local Agents",
        teams: "Teams & Roles",
        appearance: "Appearance",
        budget: "Budget & Health",
        general: "General",
      },
      kindLabels: {
        agent_adapter: "Official Adapter",
        custom_agent: "Custom Agent",
        team_pack: "Team Pack",
        skill: "Skill",
        workflow: "Workflow",
        theme: "Theme",
        local_plugin: "Local Plugin",
      },
      originLabels: { builtin: "Built-in", local: "Local", remote: "Remote" },
      cancel: "Cancel",
      confirm: "Confirm",
      save: "Save",
      delete: "Delete",
      edit: "Edit",
      install: "Install",
      uninstall: "Uninstall",
      apply: "Apply",
      export: "Export",
      copy: "Copy",
      copied: "Copied",
      stop: "Stop",
      retry: "Retry",
    },
  };

  const state = {
    boot: null,
    booted: false,
    lang: "zh",
    sidebarCollapsed: false,
    threads: loadThreads(),
    activeThreadId: null,
    target: null, // { type: "agent", id, label } | { type: "team", name }
    teamMode: "single", // "single" | "multi"
    teamSteps: [],
    attachedSkills: [],
    composerText: "",
    sessionDirectSend: false,
    slashOpen: false,
    slashIdx: 0,
    sheetOpen: false,
    sheetTab: "marketplace",
    mktCategory: "all",
    mktQuery: "",
    healthSelection: null,
    healthReport: null,
    wallpaperBust: 1,
    runPollTimer: null,
    activeTurnId: null,
    themeTimer: null,
    popoverGen: 0,
    sheetGen: 0,
    modalGen: 0,
  };

  function tr() {
    return I18N[state.lang === "en" ? "en" : "zh"];
  }
  function zh() {
    return state.lang !== "en";
  }
  function pickText(en, zhText) {
    return zh() ? zhText || en : en || zhText;
  }

  function loadThreads() {
    try {
      const raw = localStorage.getItem(STORAGE_KEY);
      const parsed = raw ? JSON.parse(raw) : [];
      return Array.isArray(parsed) ? parsed.slice(0, 40) : [];
    } catch {
      return [];
    }
  }

  function saveThreads() {
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(state.threads.slice(0, 40)));
    } catch {
      // ignore storage quota
    }
  }

  function currentThread() {
    if (!state.activeThreadId) return null;
    return state.threads.find((t) => t.id === state.activeThreadId) || null;
  }

  function ensureThread(firstPrompt) {
    let t = currentThread();
    if (!t) {
      t = {
        id: `th-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        title: (firstPrompt || tr().newThread).slice(0, 36),
        created_ms: Date.now(),
        turns: [],
      };
      state.threads.unshift(t);
      state.activeThreadId = t.id;
    } else if (!t.turns.length && firstPrompt) {
      t.title = firstPrompt.slice(0, 36);
    }
    saveThreads();
    return t;
  }

  function el(tag, attrs = {}, children = []) {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v === null || v === undefined || v === false) continue;
      if (k === "class") node.className = v;
      else if (k === "text") node.textContent = String(v);
      else if (k === "value") node.value = String(v);
      else if (k === "checked") node.checked = Boolean(v);
      else if (k === "disabled") node.disabled = Boolean(v);
      else if (k === "style" && typeof v === "object") Object.assign(node.style, v);
      else if (k.startsWith("on") && typeof v === "function") {
        node.addEventListener(k.slice(2).toLowerCase(), v);
      } else {
        node.setAttribute(k, String(v));
      }
    }
    const list = Array.isArray(children) ? children : [children];
    for (const ch of list) {
      if (ch === null || ch === undefined || ch === false) continue;
      if (typeof ch === "string" || typeof ch === "number") {
        node.appendChild(document.createTextNode(String(ch)));
      } else {
        node.appendChild(ch);
      }
    }
    return node;
  }

  function svgEl(tag, attrs = {}, children = []) {
    const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v !== null && v !== undefined) node.setAttribute(k, String(v));
    }
    for (const ch of Array.isArray(children) ? children : [children]) {
      if (!ch) continue;
      if (typeof ch === "string" || typeof ch === "number") {
        node.appendChild(document.createTextNode(String(ch)));
      } else {
        node.appendChild(ch);
      }
    }
    return node;
  }

  /* Crisp monochrome vector icons matching SF Symbols optical stroke weight (1.65px) */
  function svgIcon(name, size = 16) {
    const base = {
      width: size,
      height: size,
      viewBox: "0 0 20 20",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": "1.65",
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
      "aria-hidden": "true",
    };
    const paths = {
      sidebar: [
        svgEl("rect", { x: "2.5", y: "3.5", width: "15", height: "13", rx: "2.5" }),
        svgEl("line", { x1: "7.5", y1: "3.5", x2: "7.5", y2: "16.5" }),
      ],
      plus: [
        svgEl("line", { x1: "10", y1: "4.5", x2: "10", y2: "15.5" }),
        svgEl("line", { x1: "4.5", y1: "10", x2: "15.5", y2: "10" }),
      ],
      folder: [
        svgEl("path", { d: "M2.5 6.5a2 2 0 0 1 2-2h3.4l1.6 1.8h6a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2h-11a2 2 0 0 1-2-2v-7.8Z" }),
      ],
      moon: [
        svgEl("path", { d: "M15.8 12.2A6.5 6.5 0 0 1 7.8 4.2a6.5 6.5 0 1 0 8 8Z" }),
      ],
      sun: [
        svgEl("circle", { cx: "10", cy: "10", r: "3.2" }),
        svgEl("path", { d: "M10 2.5v1.8M10 15.7v1.8M2.5 10h1.8M15.7 10h1.8M4.7 4.7l1.3 1.3M14 14l1.3 1.3M15.3 4.7L14 6M6 14l-1.3 1.3" }),
      ],
      send: [
        svgEl("line", { x1: "10", y1: "15", x2: "10", y2: "5" }),
        svgEl("polyline", { points: "5.5 9.5 10 5 14.5 9.5" }),
      ],
      stop: [
        svgEl("rect", { x: "6", y: "6", width: "8", height: "8", rx: "1.5", fill: "currentColor", stroke: "none" }),
      ],
      market: [
        svgEl("rect", { x: "3", y: "3", width: "6", height: "6", rx: "1.5" }),
        svgEl("rect", { x: "11", y: "3", width: "6", height: "6", rx: "1.5" }),
        svgEl("rect", { x: "3", y: "11", width: "6", height: "6", rx: "1.5" }),
        svgEl("rect", { x: "11", y: "11", width: "6", height: "6", rx: "1.5" }),
      ],
      agents: [
        svgEl("circle", { cx: "7.5", cy: "7", r: "2.6" }),
        svgEl("path", { d: "M3 16c.6-2.5 2.3-3.8 4.5-3.8S11.4 13.5 12 16" }),
        svgEl("circle", { cx: "14", cy: "8", r: "2" }),
        svgEl("path", { d: "M13.5 12.6c1.8.3 3 1.4 3.5 3.4" }),
      ],
      settings: [
        svgEl("circle", { cx: "10", cy: "10", r: "2.6" }),
        svgEl("path", { d: "M10 2.8v1.7M10 15.5v1.7M4.9 4.9l1.2 1.2M13.9 13.9l1.2 1.2M2.8 10h1.7M15.5 10h1.7M4.9 15.1l1.2-1.2M13.9 6.1l1.2-1.2" }),
      ],
      chevron: [svgEl("polyline", { points: "6 8 10 12 14 8" })],
      close: [
        svgEl("line", { x1: "5.5", y1: "5.5", x2: "14.5", y2: "14.5" }),
        svgEl("line", { x1: "14.5", y1: "5.5", x2: "5.5", y2: "14.5" }),
      ],
      trash: [
        svgEl("polyline", { points: "4 6 16 6" }),
        svgEl("path", { d: "M6.5 6v9a1.5 1.5 0 0 0 1.5 1.5h4a1.5 1.5 0 0 0 1.5-1.5V6M8 6V4.5a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1V6" }),
      ],
      shield: [
        svgEl("path", { d: "M10 3l6 2.5v4.3c0 3.6-2.5 6-6 7.2-3.5-1.2-6-3.6-6-7.2V5.5L10 3Z" }),
      ],
      bolt: [
        svgEl("polygon", { points: "11 2.5 4.5 11 10 11 9 17.5 15.5 9 10 9 11 2.5" }),
      ],
      appearance: [
        svgEl("circle", { cx: "10", cy: "10", r: "6.5" }),
        svgEl("path", { d: "M10 3.5v13" }),
      ],
      budget: [
        svgEl("circle", { cx: "10", cy: "10", r: "6.5" }),
        svgEl("path", { d: "M10 6.5v7M12 8.2c0-1-1-1.5-2-1.5s-2 .5-2 1.5 1 1.4 2 1.8 2 .8 2 1.8-1 1.5-2 1.5-2-.6-2-1.5" }),
      ],
    };
    return svgEl("svg", base, paths[name] || []);
  }

  function toast(msg, kind = "ok") {
    const stack = document.getElementById("toast-stack");
    if (!stack) return;
    const item = el("div", { class: `toast ${kind}`, "data-visible": "false", text: msg });
    stack.appendChild(item);
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        item.dataset.visible = "true";
      });
    });
    setTimeout(() => {
      item.dataset.visible = "false";
      setTimeout(() => item.remove(), 240);
    }, 3100);
  }

  async function apiGet(path) {
    const res = await fetch(path, { credentials: "same-origin" });
    const data = await res.json();
    if (!res.ok || !data.ok) throw new Error(data.error || `HTTP ${res.status}`);
    return data.data;
  }

  async function apiPost(path, payload = {}) {
    const res = await fetch(path, {
      method: "POST",
      credentials: "same-origin",
      headers: {
        "Content-Type": "application/json",
        "X-Dagtie-Token": TOKEN,
      },
      body: JSON.stringify(payload),
    });
    const data = await res.json();
    if (!res.ok || !data.ok) throw new Error(data.error || `HTTP ${res.status}`);
    return data.data;
  }

  function formatUsd(nusd) {
    if (nusd === null || nusd === undefined) return "—";
    const num = Number(nusd) / 1e9;
    if (num === 0) return "$0.00";
    if (num >= 0.01) return `$${num.toFixed(2)}`;
    return `$${num.toFixed(4)}`;
  }

  function formatDuration(ms) {
    if (!ms && ms !== 0) return "";
    if (ms < 1000) return `${ms}ms`;
    return `${(ms / 1000).toFixed(1)}s`;
  }

  function formatAge(ms) {
    if (!ms) return "—";
    const diff = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    if (zh()) {
      if (diff < 60) return "刚刚";
      if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
      if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
      return `${Math.floor(diff / 86400)} 天前`;
    }
    if (diff < 60) return "just now";
    if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
    return `${Math.floor(diff / 86400)}d ago`;
  }

  function allThemes() {
    const mkt = state.boot?.marketplace;
    if (!mkt) return [];
    const map = new Map();
    for (const item of mkt.builtin || []) if (item.kind === "theme") map.set(item.id, item);
    for (const inst of mkt.installed || []) if (inst.manifest?.kind === "theme") map.set(inst.manifest.id, inst.manifest);
    return Array.from(map.values());
  }

  function installedMap() {
    const map = new Map();
    for (const inst of state.boot?.marketplace?.installed || []) map.set(inst.manifest.id, inst);
    return map;
  }

  function enabledExtensions(kind) {
    return (state.boot?.marketplace?.installed || [])
      .filter((i) => i.enabled && i.manifest?.kind === kind)
      .map((i) => i.manifest);
  }

  function allLocalAgents() {
    const ready = state.boot?.agents?.ready || [];
    const managed = state.boot?.agents?.managed_registry || [];
    const list = ready.map((a) => ({ id: a.id, label: a.label, sub: a.command }));
    for (const m of managed) {
      if (!list.some((x) => x.id === m.id)) {
        list.push({ id: m.id, label: m.id, sub: m.display_path });
      }
    }
    return list;
  }

  function ensureDefaultTarget() {
    const locals = allLocalAgents();
    const teams = state.boot?.profiles || [];
    if (state.target) {
      if (state.target.type === "agent" && locals.some((a) => a.id === state.target.id)) return;
      if (state.target.type === "team" && teams.some((p) => p.name === state.target.name)) return;
    }
    if (locals.length) {
      state.target = { type: "agent", id: locals[0].id, label: locals[0].label };
    } else if (teams.length) {
      state.target = { type: "team", name: teams[0].name };
    } else {
      state.target = null;
    }
  }

  function withSmoothThemeTransition(fn) {
    const root = document.documentElement;
    root.classList.add("theme-transition");
    if (state.themeTimer) clearTimeout(state.themeTimer);
    fn();
    state.themeTimer = setTimeout(() => {
      root.classList.remove("theme-transition");
      state.themeTimer = null;
    }, 260);
  }

  function applyAppearance() {
    const app = state.boot?.marketplace?.appearance || {
      active_theme: "midnight-studio",
      accent: null,
      glass_opacity: 88,
      has_wallpaper: false,
    };
    const initStyle = document.getElementById("dagtie-init-theme");
    if (initStyle) initStyle.remove();

    const themes = allThemes();
    const active =
      themes.find((t) => t.id === app.active_theme) ||
      themes.find((t) => t.id === "midnight-studio");
    const rootStyle = document.documentElement.style;
    if (active?.payload?.vars) {
      document.documentElement.dataset.mode = active.payload.mode === "light" ? "light" : "dark";
      for (const [k, v] of Object.entries(active.payload.vars)) {
        rootStyle.setProperty(k, v);
      }
    }
    if (app.accent) {
      rootStyle.setProperty("--accent", app.accent);
      rootStyle.setProperty("--accent-fill", app.accent);
      rootStyle.setProperty("--accent-text", app.accent);
    } else {
      rootStyle.removeProperty("--accent-fill");
      rootStyle.removeProperty("--accent-text");
    }
    const alpha = Math.max(40, Math.min(100, Number(app.glass_opacity ?? 88))) / 100;
    rootStyle.setProperty("--glass-alpha", String(alpha));

    const wp = document.getElementById("wallpaper-layer");
    if (wp) {
      if (app.has_wallpaper) {
        wp.style.backgroundImage = `url('/api/marketplace/wallpaper?v=${state.wallpaperBust}')`;
        wp.classList.add("active");
      } else {
        wp.classList.remove("active");
        setTimeout(() => {
          if (!state.boot?.marketplace?.appearance?.has_wallpaper) {
            wp.style.backgroundImage = "none";
          }
        }, 280);
      }
    }
  }

  function updateThemeToggleBtn() {
    const isLight = document.documentElement.dataset.mode === "light";
    const themeBtn = document.getElementById("btn-theme-toggle");
    if (!themeBtn) return;
    themeBtn.textContent = "";
    themeBtn.appendChild(svgIcon(isLight ? "sun" : "moon", 16));
    themeBtn.onclick = () => {
      const nextTheme =
        document.documentElement.dataset.mode === "light" ? "midnight-studio" : "warm-paper";
      updateAppearanceOptimistic({ active_theme: nextTheme });
    };
  }

  async function updateAppearanceOptimistic(patch) {
    const mkt = state.boot?.marketplace;
    if (!mkt) return;
    const prev = { ...mkt.appearance };
    const next = { ...prev };
    if (Object.prototype.hasOwnProperty.call(patch, "active_theme")) {
      next.active_theme = patch.active_theme || "midnight-studio";
    }
    if (Object.prototype.hasOwnProperty.call(patch, "accent")) {
      next.accent = patch.accent;
    }
    if (Object.prototype.hasOwnProperty.call(patch, "glass_opacity")) {
      next.glass_opacity = patch.glass_opacity;
    }
    mkt.appearance = next;
    withSmoothThemeTransition(() => {
      applyAppearance();
      updateThemeToggleBtn();
    });
    if (state.sheetOpen && state.sheetTab === "appearance") {
      syncAppearanceControlsInPlace();
    }
    try {
      const saved = await apiPost("/api/marketplace/appearance", patch);
      if (saved && state.boot?.marketplace) {
        state.boot.marketplace.appearance = saved;
      }
    } catch (e) {
      mkt.appearance = prev;
      withSmoothThemeTransition(() => {
        applyAppearance();
        updateThemeToggleBtn();
      });
      if (state.sheetOpen && state.sheetTab === "appearance") {
        syncAppearanceControlsInPlace();
      }
      toast(e.message, "err");
    }
  }

  async function refreshBootstrap(silent = false, options = {}) {
    const { preserveStage = false, preserveSheet = false } = options;
    try {
      const prevTargetKey = state.target
        ? `${state.target.type}:${state.target.id || state.target.name}`
        : "";
      const prevLang = state.lang;
      const data = await apiGet("/api/bootstrap");
      state.boot = data;
      state.lang = data.language === "en" ? "en" : "zh";
      document.documentElement.lang = state.lang === "en" ? "en" : "zh-CN";
      ensureDefaultTarget();
      const nextTargetKey = state.target
        ? `${state.target.type}:${state.target.id || state.target.name}`
        : "";
      applyAppearance();

      if (!state.booted) {
        renderApp({ bootEnter: true });
        state.booted = true;
        const shell = document.getElementById("app-shell");
        if (shell) {
          requestAnimationFrame(() => {
            requestAnimationFrame(() => {
              shell.classList.remove("is-booting");
            });
          });
        }
      } else {
        renderChrome();
        renderSidebarThreads();
        renderSidebarDock();
        if (!preserveStage || prevLang !== state.lang) {
          renderStage();
        } else if (prevTargetKey !== nextTargetKey) {
          replaceComposerInPlace();
        }
        if (state.sheetOpen && !preserveSheet) {
          if (prevLang !== state.lang) {
            updateSheetLabelsInPlace();
          }
          renderSheetContent({ preserveScroll: true });
        }
      }
      syncRunPolling();
    } catch (err) {
      if (!silent) toast(err.message, "err");
    }
  }

  function isRunBusy() {
    const p = state.boot?.active_run?.job?.phase || "idle";
    return p === "running" || p === "stopping";
  }

  function syncRunPolling() {
    if (isRunBusy() && !state.runPollTimer) {
      state.runPollTimer = setInterval(async () => {
        try {
          const active = await apiGet("/api/runs/active");
          state.boot.active_run = active;
          updateActiveTurnFromRun(active);
          const p = active?.job?.phase;
          if (p !== "running" && p !== "stopping") {
            clearInterval(state.runPollTimer);
            state.runPollTimer = null;
            saveThreads();
            syncComposerBusyState();
            await refreshBootstrap(true, { preserveStage: true });
          }
        } catch {
          // ignore transient poll glitch
        }
      }, 900);
    } else if (!isRunBusy() && state.runPollTimer) {
      clearInterval(state.runPollTimer);
      state.runPollTimer = null;
    }
  }

  function patchAssistantTurn(turn) {
    const mount = document.getElementById(`turn-${turn.id}`);
    if (!mount) return false;
    const prevLog = mount.querySelector(".log-box");
    const atBottom = prevLog
      ? prevLog.scrollTop + prevLog.clientHeight >= prevLog.scrollHeight - 20
      : true;
    const prevTop = prevLog ? prevLog.scrollTop : 0;
    const fresh = renderAssistantTurn(turn);
    mount.replaceWith(fresh);
    const nextLog = fresh.querySelector(".log-box");
    if (nextLog) nextLog.scrollTop = atBottom ? nextLog.scrollHeight : prevTop;
    return true;
  }

  function updateActiveTurnFromRun(active) {
    const thread = currentThread();
    if (!thread || !state.activeTurnId) return;
    const turn = thread.turns.find((x) => x.id === state.activeTurnId);
    if (!turn) return;
    turn.run = active;
    saveThreads();
    patchAssistantTurn(turn);
  }

  /* ==================== MAIN SHELL RENDERING ==================== */
  function renderChrome() {
    const b = state.boot;
    if (!b) return;
    const t = tr();

    const shell = document.getElementById("app-shell");
    shell.classList.toggle("sidebar-collapsed", state.sidebarCollapsed);

    document.getElementById("brand-version").textContent = b.version;

    // Sidebar toggle & close buttons
    const toggleBtn = document.getElementById("btn-sidebar-toggle");
    toggleBtn.textContent = "";
    toggleBtn.appendChild(svgIcon("sidebar", 16));
    toggleBtn.onclick = () => {
      if (window.innerWidth <= 760) {
        shell.classList.toggle("mobile-open");
      } else {
        state.sidebarCollapsed = !state.sidebarCollapsed;
        shell.classList.toggle("sidebar-collapsed", state.sidebarCollapsed);
      }
    };

    const closeBtn = document.getElementById("btn-sidebar-close");
    closeBtn.textContent = "";
    closeBtn.appendChild(svgIcon("close", 15));
    closeBtn.onclick = () => shell.classList.remove("mobile-open");

    // New thread button
    const newBtn = document.getElementById("btn-new-thread");
    newBtn.textContent = "";
    newBtn.append(svgIcon("plus", 15), el("span", { text: t.newThread }));
    newBtn.onclick = () => {
      const wasActive = Boolean(state.activeThreadId);
      state.activeThreadId = null;
      state.composerText = "";
      state.attachedSkills = [];
      shell.classList.remove("mobile-open");
      renderSidebarThreads();
      renderStage({ fade: wasActive });
    };

    // Workspace folder pill in topbar
    const wsBtn = document.getElementById("btn-workspace-pill");
    wsBtn.textContent = "";
    wsBtn.append(
      svgIcon("folder", 15),
      el("span", { class: "folder-pill-path", text: b.workspace.short_path }),
      el("span", {
        class: `dot ${b.workspace.is_git ? "dot-ok" : "dot-warn"}`,
        title: b.workspace.is_git ? t.gitOk : t.gitNo,
      })
    );
    wsBtn.onclick = () => openSwitchFolderModal();

    // Theme & language topbar controls
    updateThemeToggleBtn();

    const langBtn = document.getElementById("btn-lang-toggle");
    langBtn.textContent = state.lang === "zh" ? "EN" : "中文";
    langBtn.onclick = async () => {
      const nextLang = state.lang === "zh" ? "en" : "zh";
      try {
        await apiPost("/api/language", { language: nextLang });
        await refreshBootstrap(true);
      } catch (e) {
        toast(e.message, "err");
      }
    };
  }

  function renderApp(opts = {}) {
    if (!state.boot) return;
    renderChrome();
    renderSidebarThreads();
    renderSidebarDock();
    renderStage(opts);
  }

  function renderSidebarThreads() {
    const list = document.getElementById("thread-list");
    list.textContent = "";
    const t = tr();
    if (!state.threads.length) {
      list.appendChild(
        el("div", { class: "muted", style: { padding: "12px 10px", fontSize: "12.5px" }, text: t.noThreads })
      );
      return;
    }
    list.appendChild(el("div", { class: "thread-group-label", text: t.recent }));
    for (const th of state.threads) {
      const row = el(
        "div",
        {
          class: `thread-row ${th.id === state.activeThreadId ? "active" : ""}`,
          role: "listitem",
          onClick: () => {
            if (state.activeThreadId === th.id) return;
            state.activeThreadId = th.id;
            document.getElementById("app-shell").classList.remove("mobile-open");
            renderSidebarThreads();
            renderStage({ fade: true });
          },
        },
        [
          el("span", { class: "thread-title", text: th.title }),
          el("button", {
            type: "button",
            class: "thread-del",
            "aria-label": t.delete,
            onClick: (e) => {
              e.stopPropagation();
              state.threads = state.threads.filter((x) => x.id !== th.id);
              if (state.activeThreadId === th.id) {
                state.activeThreadId = null;
                saveThreads();
                renderSidebarThreads();
                renderStage({ fade: true });
              } else {
                saveThreads();
                renderSidebarThreads();
              }
            },
          }, [svgIcon("close", 13)]),
        ]
      );
      list.appendChild(row);
    }
  }

  function renderSidebarDock() {
    const b = state.boot;
    const t = tr();
    const dock = document.getElementById("sidebar-dock");
    dock.textContent = "";
    const enabledCount = (b.marketplace?.installed || []).filter((x) => x.enabled).length;
    const readyCount = b.agents?.ready?.length || 0;

    dock.append(
      el("button", { type: "button", class: "dock-row", onClick: () => openSheet("marketplace") }, [
        svgIcon("market", 15),
        el("span", { text: t.dockMarket }),
        enabledCount ? el("span", { class: "dock-badge", text: String(enabledCount) }) : null,
      ]),
      el("button", { type: "button", class: "dock-row", onClick: () => openSheet("agents") }, [
        svgIcon("agents", 15),
        el("span", { text: t.dockAgents }),
        el("span", { class: "dock-badge", style: { display: "inline-flex", alignItems: "center", gap: "5px" } }, [
          el("span", { class: `dot ${readyCount ? "dot-ok" : ""}` }),
          el("span", { text: String(readyCount) }),
        ]),
      ]),
      el("button", { type: "button", class: "dock-row", onClick: () => openSheet("appearance") }, [
        svgIcon("settings", 15),
        el("span", { text: t.dockSettings }),
      ])
    );
  }

  /* ==================== STAGE: EMPTY HERO VS ACTIVE THREAD ==================== */
  function replaceComposerInPlace() {
    const current = document.querySelector("#stage .composer-shell");
    if (!current) return false;
    const prevFocus = document.activeElement?.id === "composer-textarea";
    const fresh = buildComposer();
    current.replaceWith(fresh);
    if (prevFocus) {
      const ta = document.getElementById("composer-textarea");
      if (ta) {
        ta.focus();
        ta.setSelectionRange(ta.value.length, ta.value.length);
      }
    }
    return true;
  }

  function syncComposerBusyState() {
    replaceComposerInPlace();
  }

  function renderStage(opts = {}) {
    const { bootEnter = false, fade = false } = opts;
    const stage = document.getElementById("stage");
    stage.textContent = "";
    const thread = currentThread();
    const b = state.boot;
    const t = tr();

    if (!thread || !thread.turns.length) {
      const readyCount = b.agents?.ready?.length || 0;
      const cls = `stage-empty${bootEnter ? " boot-enter" : fade ? " stage-fade" : ""}`;
      const emptyWrap = el("div", { class: cls }, [
        el("div", { class: "empty-header" }, [
          el("div", { class: "empty-mark", text: "◆" }),
          el("h1", { class: "empty-title", text: t.greeting }),
          el("p", { class: "empty-sub", text: t.greetingSub }),
        ]),
        buildComposer(),
        el(
          "div",
          { class: "starter-row" },
          t.starters.map((prompt) =>
            el("button", {
              type: "button",
              class: "starter-chip",
              text: prompt,
              onClick: () => {
                state.composerText = prompt;
                const input = document.getElementById("composer-textarea");
                if (input) {
                  input.value = prompt;
                  autoResize(input);
                  input.focus();
                  input.setSelectionRange(prompt.length, prompt.length);
                }
                const send = document.getElementById("btn-composer-send");
                if (send && !isRunBusy()) send.disabled = false;
              },
            })
          )
        ),
        el("div", { class: "empty-footnote" }, [
          el("span", { class: `dot ${readyCount ? "dot-ok" : "dot-warn"}` }),
          el("span", { text: readyCount ? t.readyFootnote(readyCount) : t.noAgentsFootnote }),
        ]),
      ]);
      stage.appendChild(emptyWrap);
      return;
    }

    const scroll = el("div", { class: `thread-scroll${fade ? " stage-fade" : ""}`, id: "thread-scroll" });
    const inner = el("div", { class: "thread-inner" });
    for (const turn of thread.turns) {
      if (turn.role === "user") {
        inner.appendChild(
          el("div", { class: "turn-user" }, [
            el("div", { class: "user-bubble", text: turn.text }),
          ])
        );
      } else {
        inner.appendChild(renderAssistantTurn(turn));
      }
    }
    scroll.appendChild(inner);
    stage.append(scroll, el("div", { class: "composer-dock" }, [buildComposer()]));
    requestAnimationFrame(() => {
      scroll.scrollTop = scroll.scrollHeight;
    });
  }

  /* ==================== APPLE COMPOSER & SLASH COMMANDS ==================== */
  function buildComposer() {
    const t = tr();
    const busy = isRunBusy();
    const shell = el("div", { class: "composer-shell" });
    const box = el("div", { class: "composer-box" });

    // Attached skill chips
    if (state.attachedSkills.length) {
      box.appendChild(
        el(
          "div",
          { class: "composer-chips" },
          state.attachedSkills.map((sk, idx) =>
            el("span", { class: "attached-chip" }, [
              el("span", { text: pickText(sk.name, sk.name_zh) }),
              el("button", {
                type: "button",
                text: "×",
                onClick: () => {
                  state.attachedSkills.splice(idx, 1);
                  replaceComposerInPlace();
                },
              }),
            ])
          )
        )
      );
    }

    const textarea = el("textarea", {
      id: "composer-textarea",
      class: "composer-input",
      rows: "2",
      value: state.composerText,
      placeholder: busy ? t.placeholderBusy : t.placeholder,
      disabled: busy,
      onInput: (e) => {
        state.composerText = e.target.value;
        autoResize(textarea);
        const val = textarea.value;
        if (val.startsWith("/")) {
          state.slashOpen = true;
          state.slashIdx = 0;
          renderSlashMenu(shell);
        } else if (state.slashOpen) {
          state.slashOpen = false;
          renderSlashMenu(shell);
        }
        const send = document.getElementById("btn-composer-send");
        if (send && !busy) send.disabled = !state.composerText.trim();
      },
      onKeydown: (e) => {
        if (state.slashOpen) {
          const items = getSlashItems();
          if (e.key === "ArrowDown") {
            e.preventDefault();
            state.slashIdx = (state.slashIdx + 1) % Math.max(1, items.length);
            renderSlashMenu(shell);
            return;
          }
          if (e.key === "ArrowUp") {
            e.preventDefault();
            state.slashIdx = (state.slashIdx - 1 + items.length) % Math.max(1, items.length);
            renderSlashMenu(shell);
            return;
          }
          if (e.key === "Escape") {
            e.preventDefault();
            state.slashOpen = false;
            renderSlashMenu(shell);
            return;
          }
          if (e.key === "Enter" && !e.shiftKey && items[state.slashIdx]) {
            e.preventDefault();
            runSlashItem(items[state.slashIdx]);
            return;
          }
        }
        if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
          e.preventDefault();
          if (!busy && state.composerText.trim()) submitComposer();
        }
      },
    });
    box.appendChild(textarea);
    requestAnimationFrame(() => autoResize(textarea));

    // Inline multi-step drawer when Team + Multi-Step mode is selected
    if (state.target?.type === "team" && state.teamMode === "multi") {
      box.appendChild(buildInlineStepsDrawer());
    }

    // Composer bottom toolbar
    const targetLabel = !state.target
      ? pickText("Select Agent / Team", "选择助手或团队")
      : state.target.type === "agent"
        ? state.target.label
        : `${pickText("Team", "团队")} · ${state.target.name}`;

    const targetBtn = el(
      "button",
      {
        type: "button",
        class: "ctrl-pill",
        onClick: (e) => openTargetPopover(e.currentTarget),
      },
      [
        svgIcon(state.target?.type === "team" ? "agents" : "bolt", 13),
        el("span", { text: targetLabel }),
        svgIcon("chevron", 12),
      ]
    );

    const slashBtn = el(
      "button",
      {
        type: "button",
        class: "ctrl-pill quiet",
        title: pickText("Commands & Skills (/)", "技能与快捷指令 (/)"),
        onClick: () => {
          state.slashOpen = !state.slashOpen;
          state.slashIdx = 0;
          renderSlashMenu(shell);
        },
      },
      [el("span", { class: "mono", text: "/" })]
    );

    const teamModeBtn =
      state.target?.type === "team"
        ? el("button", {
            type: "button",
            class: `ctrl-pill quiet ${state.teamMode === "multi" ? "active" : ""}`,
            text: state.teamMode === "multi" ? t.multiStep : t.singleRole,
            onClick: () => {
              state.teamMode = state.teamMode === "single" ? "multi" : "single";
              if (state.teamMode === "multi" && !state.teamSteps.length) {
                const roles = getSelectedTeamRoles();
                state.teamSteps = [
                  { id: "step_1", agent_id: roles[0] || "", goal: "", depends_on: [], handoff_from: [] },
                  { id: "step_2", agent_id: roles[1] || roles[0] || "", goal: "", depends_on: ["step_1"], handoff_from: ["step_1"] },
                ];
              }
              replaceComposerInPlace();
            },
          })
        : null;

    const authLabel = el("span", { text: state.sessionDirectSend ? t.autoMode : t.confirmMode });
    const authBtn =
      state.target?.type === "agent"
        ? el(
            "button",
            {
              type: "button",
              class: `ctrl-pill quiet ${state.sessionDirectSend ? "active" : ""}`,
              title: pickText(
                "Toggle whether this session confirms each message before calling the local agent",
                "切换：每次发前确认，或本会话直接发送"
              ),
              onClick: (e) => {
                state.sessionDirectSend = !state.sessionDirectSend;
                e.currentTarget.classList.toggle("active", state.sessionDirectSend);
                authLabel.textContent = state.sessionDirectSend ? tr().autoMode : tr().confirmMode;
              },
            },
            [svgIcon("shield", 13), authLabel]
          )
        : null;

    const sendBtn = busy
      ? el("button", {
          id: "btn-composer-send",
          type: "button",
          class: "send-btn stop",
          "aria-label": t.stop,
          onClick: async () => {
            try {
              await apiPost("/api/runs/stop", {});
              toast(pickText("Stopping gracefully…", "正在优雅停止并清理现场…"));
              await refreshBootstrap(true, { preserveStage: true });
            } catch (err) {
              toast(err.message, "err");
            }
          },
        }, [svgIcon("stop", 14)])
      : el("button", {
          id: "btn-composer-send",
          type: "button",
          class: "send-btn",
          disabled: !state.composerText.trim(),
          "aria-label": pickText("Send", "发送"),
          onClick: () => submitComposer(),
        }, [svgIcon("send", 15)]);

    box.appendChild(
      el("div", { class: "composer-bar" }, [
        el("div", { class: "composer-bar-left" }, [targetBtn, slashBtn, teamModeBtn]),
        el("div", { class: "composer-bar-right" }, [authBtn, sendBtn]),
      ])
    );

    shell.appendChild(box);
    if (state.slashOpen) renderSlashMenu(shell);
    return shell;
  }

  function autoResize(ta) {
    ta.style.height = "auto";
    ta.style.height = `${Math.min(200, Math.max(44, ta.scrollHeight))}px`;
  }

  function getSelectedTeamRoles() {
    if (state.target?.type !== "team") return [];
    const team = (state.boot?.profiles || []).find((p) => p.name === state.target.name);
    return team ? Object.keys(team.config.agents || {}) : [];
  }

  function buildInlineStepsDrawer() {
    const roles = getSelectedTeamRoles();
    const wrap = el("div", { class: "steps-drawer" });
    state.teamSteps.forEach((step, idx) => {
      const rSel = el("select", {
        class: "select",
        onChange: (e) => (step.agent_id = e.target.value),
      });
      for (const r of roles) {
        rSel.appendChild(el("option", { value: r, text: r, selected: step.agent_id === r ? "selected" : null }));
      }
      wrap.appendChild(
        el("div", { class: "step-mini-row" }, [
          el("input", { class: "input mono", value: step.id, placeholder: "step_id", onInput: (e) => (step.id = e.target.value) }),
          rSel,
          el("input", { class: "input", value: step.goal, placeholder: pickText("Step goal…", "这一步要做什么…"), onInput: (e) => (step.goal = e.target.value) }),
          state.teamSteps.length > 1
            ? el("button", {
                type: "button",
                class: "icon-btn",
                onClick: () => {
                  state.teamSteps.splice(idx, 1);
                  replaceComposerInPlace();
                },
              }, [svgIcon("close", 13)])
            : el("span"),
        ])
      );
    });
    wrap.appendChild(
      el("div", { class: "btn-row" }, [
        el("button", {
          type: "button",
          class: "btn btn-sm btn-plain",
          text: pickText("+ Add step", "+ 增加一步"),
          onClick: () => {
            const prev = state.teamSteps[state.teamSteps.length - 1];
            state.teamSteps.push({
              id: `step_${state.teamSteps.length + 1}`,
              agent_id: roles[state.teamSteps.length % Math.max(1, roles.length)] || "",
              goal: "",
              depends_on: prev ? [prev.id] : [],
              handoff_from: prev ? [prev.id] : [],
            });
            replaceComposerInPlace();
          },
        }),
      ])
    );
    return wrap;
  }

  function getSlashItems() {
    const q = state.composerText.startsWith("/") ? state.composerText.slice(1).trim().toLowerCase() : "";
    const base = [
      { cmd: "/market", label: pickText("Plugin Marketplace", "打开插件市场"), sub: pickText("Browse or add extensions", "自由装卸主题、技能、模板与助手"), action: () => openSheet("marketplace") },
      { cmd: "/agents", label: pickText("Local Agents", "本机助手管理"), sub: pickText("Scan, install adapters or register custom", "扫描本机助手或安装官方适配器"), action: () => openSheet("agents") },
      { cmd: "/teams", label: pickText("Teams & Roles", "团队与角色配置"), sub: pickText("Create or edit multi-agent teams", "配置多人协作团队"), action: () => openSheet("teams") },
      { cmd: "/appearance", label: pickText("Appearance & Wallpaper", "外观与壁纸设置"), sub: pickText("Themes, glass opacity & wallpaper", "切换主题、卡片透明度与本地壁纸"), action: () => openSheet("appearance") },
      { cmd: "/budget", label: pickText("Budget & Health", "本地预算与体检"), sub: pickText("USD caps and token cache diagnostics", "美元上限与上下文缓存体检"), action: () => openSheet("budget") },
      { cmd: "/new", label: pickText("New Conversation", "新建空白对话"), sub: pickText("Start a fresh thread", "开启一段新对话"), action: () => { state.activeThreadId = null; renderSidebarThreads(); renderStage({ fade: true }); } },
    ];
    for (const sk of enabledExtensions("skill")) {
      base.push({
        cmd: `/skill ${sk.id}`,
        label: pickText(sk.name, sk.name_zh),
        sub: pickText("Attach installed skill prompt", "附带已安装的技能提示词"),
        action: () => {
          if (!state.attachedSkills.some((x) => x.id === sk.id)) state.attachedSkills.push(sk);
          state.composerText = "";
          replaceComposerInPlace();
        },
      });
    }
    for (const wf of enabledExtensions("workflow")) {
      base.push({
        cmd: `/flow ${wf.id}`,
        label: pickText(wf.name, wf.name_zh),
        sub: pickText("Load installed workflow into team mode", "载入多步骤协作流程模板"),
        action: () => {
          const teams = state.boot?.profiles || [];
          if (!teams.length) {
            toast(pickText("Create a team first to use workflow templates.", "请先在「团队与角色」建一个团队即可套用流程模板。"), "err");
            openSheet("teams");
            return;
          }
          if (state.target?.type !== "team") state.target = { type: "team", name: teams[0].name };
          state.teamMode = "multi";
          const roles = getSelectedTeamRoles();
          state.teamSteps = wf.payload.steps.map((s, i) => ({
            id: s.id,
            agent_id: roles.includes(s.role_hint) ? s.role_hint : roles[i % roles.length] || roles[0],
            goal: s.goal_template,
            depends_on: [...(s.depends_on || [])],
            handoff_from: [...(s.handoff_from || [])],
          }));
          state.composerText = "";
          replaceComposerInPlace();
        },
      });
    }
    if (!q) return base;
    return base.filter((x) => `${x.cmd} ${x.label} ${x.sub}`.toLowerCase().includes(q));
  }

  function renderSlashMenu(shell) {
    const existing = shell.querySelector(".slash-menu");
    if (existing) existing.remove();
    if (!state.slashOpen) return;
    const items = getSlashItems();
    if (!items.length) return;
    const menu = el(
      "div",
      { class: "slash-menu", role: "listbox" },
      items.map((item, idx) =>
        el(
          "button",
          {
            type: "button",
            class: `menu-row ${idx === state.slashIdx ? "selected" : ""}`,
            onClick: () => runSlashItem(item),
          },
          [
            el("div", {}, [
              el("div", { style: { fontWeight: "500" }, text: item.label }),
              el("div", { class: "menu-row-sub", text: item.sub }),
            ]),
            el("span", { class: "mono muted", text: item.cmd }),
          ]
        )
      )
    );
    shell.appendChild(menu);
  }

  function runSlashItem(item) {
    state.slashOpen = false;
    state.composerText = "";
    item.action();
  }

  function closeTargetPopover() {
    const layer = document.getElementById("popover-layer");
    if (!layer || layer.dataset.open !== "true") return;
    layer.dataset.open = "false";
    layer.setAttribute("aria-hidden", "true");
    const gen = ++state.popoverGen;
    setTimeout(() => {
      if (state.popoverGen === gen && layer.dataset.open !== "true") {
        layer.textContent = "";
      }
    }, 150);
  }

  function openTargetPopover(anchor) {
    const layer = document.getElementById("popover-layer");
    if (layer.dataset.open === "true") {
      closeTargetPopover();
      return;
    }
    state.popoverGen += 1;
    layer.textContent = "";
    const locals = allLocalAgents();
    const teams = state.boot?.profiles || [];
    const rect = anchor.getBoundingClientRect();

    const menu = el("div", {
      class: "popover-menu",
      style: {
        left: `${Math.max(12, Math.min(rect.left, window.innerWidth - 310))}px`,
        bottom: `${Math.max(12, window.innerHeight - rect.top + 8)}px`,
      },
    });

    menu.appendChild(el("div", { class: "menu-section-label", text: pickText("Local Agents (Direct Chat)", "本机直连助手（直接对话）") }));
    if (locals.length) {
      for (const a of locals) {
        const active = state.target?.type === "agent" && state.target.id === a.id;
        menu.appendChild(
          el("button", {
            type: "button",
            class: `menu-row ${active ? "selected" : ""}`,
            onClick: () => {
              state.target = { type: "agent", id: a.id, label: a.label };
              closeTargetPopover();
              replaceComposerInPlace();
            },
          }, [
            el("div", {}, [
              el("div", { style: { fontWeight: "500" }, text: a.label }),
              el("div", { class: "menu-row-sub mono", text: a.sub }),
            ]),
            active ? el("span", { class: "dot dot-ok" }) : null,
          ])
        );
      }
    } else {
      menu.appendChild(
        el("button", {
          type: "button",
          class: "menu-row",
          onClick: () => { closeTargetPopover(); openSheet("agents"); },
        }, [el("span", { class: "muted", text: pickText("Scan or install adapters…", "去扫描或安装官方适配器…") })])
      );
    }

    menu.appendChild(el("div", { class: "menu-section-label", style: { marginTop: "6px" }, text: pickText("Multi-Agent Teams", "多人协作团队") }));
    for (const p of teams) {
      const active = state.target?.type === "team" && state.target.name === p.name;
      menu.appendChild(
        el("button", {
          type: "button",
          class: `menu-row ${active ? "selected" : ""}`,
          onClick: () => {
            state.target = { type: "team", name: p.name };
            closeTargetPopover();
            replaceComposerInPlace();
          },
        }, [
          el("div", {}, [
            el("div", { style: { fontWeight: "500" }, text: p.name }),
            el("div", { class: "menu-row-sub", text: `${Object.keys(p.config.agents || {}).length} ${pickText("roles", "个角色")} · ${p.kind}` }),
          ]),
          active ? el("span", { class: "dot dot-ok" }) : null,
        ])
      );
    }
    menu.appendChild(
      el("button", {
        type: "button",
        class: "menu-row",
        onClick: () => { closeTargetPopover(); openTeamEditorModal(null); },
      }, [el("span", { style: { color: "var(--accent-text)", fontWeight: "500" }, text: pickText("+ New Team…", "+ 新建协作团队…") })])
    );

    layer.appendChild(menu);
    layer.onclick = (e) => { if (e.target === layer) closeTargetPopover(); };
    layer.setAttribute("aria-hidden", "false");
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        layer.dataset.open = "true";
      });
    });
  }

  function appendTurnsToStage(userTurn, assistantTurn) {
    const scroll = document.getElementById("thread-scroll");
    const inner = scroll?.querySelector(".thread-inner");
    if (!scroll || !inner) {
      renderStage({ fade: true });
      return;
    }
    const uNode = el("div", { class: "turn-user turn-enter" }, [
      el("div", { class: "user-bubble", text: userTurn.text }),
    ]);
    const aNode = renderAssistantTurn(assistantTurn);
    aNode.classList.add("turn-enter");
    inner.append(uNode, aNode);
    replaceComposerInPlace();
    requestAnimationFrame(() => {
      scroll.scrollTo({ top: scroll.scrollHeight, behavior: "smooth" });
    });
  }

  /* ==================== SUBMITTING PROMPTS IN CHAT ==================== */
  async function submitComposer() {
    const raw = state.composerText.trim();
    if (!raw) return;

    // Handle typed slash commands cleanly
    if (raw.startsWith("/")) {
      const items = getSlashItems();
      if (items.length) {
        runSlashItem(items[0]);
        return;
      }
    }

    if (!state.target) {
      toast(pickText("Select a local agent or create a team first.", "请先在输入框左下角选择一个本机助手或团队。"), "err");
      return;
    }

    const skillPrefix = state.attachedSkills.length
      ? state.attachedSkills.map((sk) => `[${pickText(sk.name, sk.name_zh)}]\n${sk.payload.prompt}`).join("\n\n") + "\n\n"
      : "";
    const fullPrompt = `${skillPrefix}${raw}`;

    const thread = ensureThread(raw);
    const userTurn = { id: `u-${Date.now()}`, role: "user", text: raw };
    thread.turns.push(userTurn);
    state.composerText = "";
    state.slashOpen = false;
    state.attachedSkills = [];

    if (state.target.type === "agent") {
      const turn = {
        id: `a-${Date.now()}-${Math.random().toString(36).slice(2, 5)}`,
        role: "assistant",
        kind: "chat",
        agent_id: state.target.id,
        agent_label: state.target.label,
        prompt: fullPrompt,
        awaitingConfirm: !state.sessionDirectSend,
        run: null,
      };
      thread.turns.push(turn);
      saveThreads();
      renderSidebarThreads();
      appendTurnsToStage(userTurn, turn);

      if (state.sessionDirectSend) {
        await launchDirectChatTurn(turn);
      }
      return;
    }

    // Team mode -> offline preview right inside the conversation!
    if (!state.boot?.workspace?.is_git) {
      toast(pickText("Switch into a Git repository first to preview team plans.", "团队协作方案需要先切换到代码仓库目录。"), "err");
      openSwitchFolderModal();
      return;
    }
    const turn = {
      id: `t-${Date.now()}-${Math.random().toString(36).slice(2, 5)}`,
      role: "assistant",
      kind: "team",
      team_name: state.target.name,
      prompt: fullPrompt,
      preview: null,
      error: null,
      run: null,
    };
    thread.turns.push(turn);
    saveThreads();
    renderSidebarThreads();
    appendTurnsToStage(userTurn, turn);

    try {
      const roles = getSelectedTeamRoles();
      const request = {
        goal: fullPrompt,
        primary_agent: state.teamMode === "single" ? roles[0] || null : null,
        work_items:
          state.teamMode === "multi"
            ? state.teamSteps.map((s) => ({
                id: s.id.trim(),
                agent_id: s.agent_id,
                goal: (s.goal || raw).trim(),
                depends_on: s.depends_on || [],
                handoff_from: s.handoff_from || [],
              }))
            : [],
        shared_data: "",
      };
      turn.preview = await apiPost("/api/plan/preview", { profile: state.target.name, request });
      saveThreads();
      if (!patchAssistantTurn(turn)) renderStage();
    } catch (err) {
      turn.error = err.message;
      saveThreads();
      if (!patchAssistantTurn(turn)) renderStage();
    }
  }

  async function launchDirectChatTurn(turn) {
    turn.awaitingConfirm = false;
    turn.error = null;
    state.activeTurnId = turn.id;
    try {
      const job = await apiPost("/api/chat/send", {
        agent_id: turn.agent_id,
        prompt: turn.prompt,
        confirmed: true,
      });
      turn.run = { job, mixed_status: null };
      state.boot.active_run = turn.run;
      saveThreads();
      if (!patchAssistantTurn(turn)) renderStage();
      syncComposerBusyState();
      syncRunPolling();
    } catch (err) {
      turn.error = err.message;
      saveThreads();
      if (!patchAssistantTurn(turn)) renderStage();
    }
  }

  /* ==================== INLINE ASSISTANT TURN RENDERING ==================== */
  function renderAssistantTurn(turn) {
    const t = tr();
    const wrap = el("div", { id: `turn-${turn.id}`, class: "turn-assistant" });
    const title = turn.kind === "team" ? `${pickText("Team", "团队")} · ${turn.team_name}` : turn.agent_label || turn.agent_id;
    const job = turn.run?.job;
    const phase = job?.phase;
    const running = phase === "running" || phase === "stopping";

    wrap.appendChild(
      el("div", { class: "turn-head" }, [
        el("span", { class: "turn-avatar", text: turn.kind === "team" ? "◎" : "◆" }),
        el("span", { style: { color: "var(--text)" }, text: title }),
        running
          ? el("span", { class: "pill pill-accent" }, [
              el("span", { class: "dot dot-live" }),
              el("span", { text: phase === "stopping" ? pickText("Stopping…", "正在停止…") : pickText("Working…", "处理中…") }),
            ])
          : phase === "succeeded"
            ? el("span", { class: "pill pill-ok", text: pickText("Done", "已完成") })
            : phase === "failed" || turn.error
              ? el("span", { class: "pill pill-err", text: pickText("Error", "出错") })
              : phase === "cancelled"
                ? el("span", { class: "pill pill-warn", text: pickText("Stopped", "已停止") })
                : null,
      ])
    );

    const body = el("div", { class: "turn-body" });

    if (turn.error) {
      body.appendChild(
        el("div", { class: "inline-card", style: { borderColor: "var(--red)" } }, [
          el("div", { style: { color: "var(--red)", fontSize: "13.5px" }, text: turn.error }),
        ])
      );
    }

    // 1. Direct Agent Chat Turn
    if (turn.kind === "chat") {
      if (turn.awaitingConfirm) {
        body.appendChild(
          el("div", { class: "inline-confirm-bar" }, [
            el("div", { style: { fontSize: "13.5px" } }, [
              el("span", {
                text: pickText(
                  `Invoke local ${title} in ${state.boot?.workspace?.short_path}?`,
                  `即将调用本机 ${title} 在 ${state.boot?.workspace?.short_path} 中处理这条消息`
                ),
              }),
            ]),
            el("div", { class: "btn-row" }, [
              el("button", {
                type: "button",
                class: "btn btn-sm btn-prominent",
                text: pickText("Confirm & Send", "确认发送"),
                onClick: () => launchDirectChatTurn(turn),
              }),
              el("button", {
                type: "button",
                class: "btn btn-sm",
                text: pickText("Allow This Session", "本会话直发"),
                onClick: () => {
                  state.sessionDirectSend = true;
                  launchDirectChatTurn(turn);
                },
              }),
              el("button", {
                type: "button",
                class: "btn btn-sm btn-plain",
                text: t.cancel,
                onClick: () => {
                  turn.awaitingConfirm = false;
                  turn.cancelled = true;
                  saveThreads();
                  if (!patchAssistantTurn(turn)) renderStage();
                },
              }),
            ]),
          ])
        );
      } else if (turn.cancelled) {
        body.appendChild(el("div", { class: "muted", text: pickText("Cancelled before sending.", "已取消发送。") }));
      } else if (job) {
        if (running) {
          body.appendChild(
            el("div", { class: "inline-confirm-bar" }, [
              el("span", { class: "muted", text: pickText(`Waiting for ${title} to reply…`, `正在等待 ${title} 回复…`) }),
              el("button", {
                type: "button",
                class: "btn btn-sm btn-destructive",
                text: t.stop,
                onClick: async () => {
                  await apiPost("/api/runs/stop", {});
                  await refreshBootstrap(true, { preserveStage: true });
                },
              }),
            ])
          );
        }
        if (job.reply_text) {
          body.appendChild(renderSafeMarkdown(job.reply_text));
        } else if (!running && job.logs?.length) {
          body.appendChild(el("div", { class: "log-box", text: job.logs.join("\n") }));
        }
        if (!running) {
          const usage = job.reply_meta?.session_usage;
          const metaParts = [];
          if (job.reply_meta?.elapsed_ms || job.elapsed_ms) {
            metaParts.push(formatDuration(job.reply_meta?.elapsed_ms || job.elapsed_ms));
          }
          if (usage?.used) {
            metaParts.push(`${usage.used.toLocaleString()} tokens`);
          }
          body.appendChild(
            el("div", { class: "turn-footer" }, [
              metaParts.length ? el("span", { class: "mono", text: metaParts.join(" · ") }) : null,
              el("button", {
                type: "button",
                class: "btn btn-sm btn-plain",
                text: t.retry,
                onClick: () => launchDirectChatTurn(turn),
              }),
            ])
          );
        }
      }
    }

    // 2. Multi-Agent Team Plan & Run Turn
    if (turn.kind === "team" && turn.preview) {
      const summary = turn.preview.ticket?.preview?.summary || {};
      const waves = summary.waves_assuming_success || [];
      const taskMeta = new Map((summary.tasks || []).map((x) => [x.task, x]));
      const waveStrip = el("div", { class: "wave-strip" });
      waves.forEach((w, wi) => {
        if (wi > 0) waveStrip.appendChild(el("span", { class: "wave-arrow", text: "→" }));
        waveStrip.appendChild(
          el("div", { class: "wave-col" }, [
            el("span", { class: "muted", style: { fontSize: "11px", fontWeight: "600" }, text: pickText(`Wave ${wi + 1}`, `第 ${wi + 1} 波`) }),
            ...w.map((tid) => {
              const m = taskMeta.get(tid) || {};
              return el("span", { class: "pill", text: `${tid} · ${m.agent || "—"}` });
            }),
          ])
        );
      });

      const planCard = el("div", { class: "inline-card" }, [
        el("div", { style: { display: "flex", flexWrap: "wrap", justifyContent: "space-between", alignItems: "center", gap: "8px" } }, [
          el("div", {}, [
            el("div", { style: { fontWeight: "600", fontSize: "13.5px" }, text: pickText("Offline Plan Preview (0 model calls)", "离线协作方案预览（未消耗额度）") }),
            el("div", { class: "muted mono", style: { fontSize: "11.5px", marginTop: "2px" }, text: `${pickText("Parallel", "并行")} ${summary.max_parallel || 1} · ${pickText("Est.", "估算")} ${formatUsd(summary.estimated_total_cost_nusd)}` }),
          ]),
          !job
            ? el("button", {
                type: "button",
                class: "btn btn-sm btn-prominent",
                disabled: !state.boot?.features?.can_execute,
                text: pickText("Approve & Run", "确认并运行"),
                onClick: () => launchTeamTurn(turn),
              })
            : null,
        ]),
        waveStrip,
      ]);

      // Live mixed tasks + handoff approvals (uses fixed `mt.task` & `mt.awaiting_approval`!)
      const mixedTasks = turn.run?.mixed_status?.tasks;
      if (Array.isArray(mixedTasks) && mixedTasks.length) {
        const list = el("div", { class: "grouped-list" });
        for (const mt of mixedTasks) {
          const taskId = mt.task || mt.id || "—";
          const waiting = mt.awaiting_approval || mt.missing_approvals || [];
          list.appendChild(
            el("div", { class: "grouped-row" }, [
              el("div", { style: { display: "flex", alignItems: "center", gap: "8px" } }, [
                el("strong", { class: "mono", text: taskId }),
                el("span", { class: "pill", text: mt.status || "pending" }),
              ]),
              waiting.length
                ? el("div", { class: "btn-row" }, waiting.map((srcTask) =>
                    el("button", {
                      type: "button",
                      class: "btn btn-sm btn-prominent",
                      text: pickText(`Review Handoff ${srcTask}`, `审核交接 ${srcTask}`),
                      onClick: () => openHandoffApproveModal(job.run_name, srcTask, taskId),
                    })
                  ))
                : null,
            ])
          );
        }
        planCard.appendChild(list);
      }

      if (job?.logs?.length) {
        planCard.appendChild(el("div", { class: "log-box", text: job.logs.join("\n") }));
      }
      if (running) {
        planCard.appendChild(
          el("div", { class: "btn-row", style: { justifyContent: "flex-end" } }, [
            el("button", {
              type: "button",
              class: "btn btn-sm btn-destructive",
              text: t.stop,
              onClick: async () => {
                await apiPost("/api/runs/stop", {});
                await refreshBootstrap(true);
              },
            }),
          ])
        );
      }
      body.appendChild(planCard);
    }

    wrap.appendChild(body);
    return wrap;
  }

  async function launchTeamTurn(turn) {
    const runName = `run-${Date.now().toString().slice(-5)}`;
    state.activeTurnId = turn.id;
    try {
      const job = await apiPost("/api/runs/start", {
        run_name: runName,
        approval_id: turn.preview.approval_id,
        confirmed: true,
      });
      turn.run = { job, mixed_status: null };
      state.boot.active_run = turn.run;
      saveThreads();
      if (!patchAssistantTurn(turn)) renderStage();
      syncComposerBusyState();
      syncRunPolling();
    } catch (err) {
      toast(err.message, "err");
    }
  }

  /* Safe DOM-only Markdown renderer (paragraphs, lists, inline code, fenced code blocks with Copy) */
  function renderSafeMarkdown(text) {
    const root = el("div", { class: "md-prose" });
    const parts = String(text || "").split(/(```[\s\S]*?```)/g);
    for (const part of parts) {
      if (!part) continue;
      if (part.startsWith("```") && part.endsWith("```")) {
        const inner = part.slice(3, -3);
        const nl = inner.indexOf("\n");
        const lang = nl > -1 ? inner.slice(0, nl).trim() : "";
        const code = nl > -1 ? inner.slice(nl + 1) : inner;
        const copyBtn = el("button", {
          type: "button",
          class: "btn btn-sm btn-plain",
          text: tr().copy,
          onClick: async () => {
            try {
              await navigator.clipboard.writeText(code);
              copyBtn.textContent = tr().copied;
              setTimeout(() => (copyBtn.textContent = tr().copy), 1400);
            } catch {
              toast(pickText("Copy unavailable", "复制失败"), "err");
            }
          },
        });
        root.appendChild(
          el("div", { class: "code-block" }, [
            el("div", { class: "code-block-head" }, [el("span", { text: lang || "code" }), copyBtn]),
            el("pre", { text: code }),
          ])
        );
      } else {
        for (const para of part.split(/\n{2,}/)) {
          const trimmed = para.trim();
          if (!trimmed) continue;
          const pNode = el("p");
          const tokens = trimmed.split(/(`[^`]+`)/g);
          for (const tok of tokens) {
            if (tok.startsWith("`") && tok.endsWith("`") && tok.length > 2) {
              pNode.appendChild(el("code", { class: "md-inline-code", text: tok.slice(1, -1) }));
            } else {
              pNode.appendChild(document.createTextNode(tok));
            }
          }
          root.appendChild(pNode);
        }
      }
    }
    return root;
  }

  /* ==================== APPLE MACOS SETTINGS & MARKETPLACE SHEET ==================== */
  function openSheet(tab = "marketplace") {
    state.sheetGen += 1;
    if (state.sheetOpen && document.querySelector("#sheet-root .sheet-window")) {
      switchSheetTab(tab);
      return;
    }
    state.sheetTab = tab;
    state.sheetOpen = true;
    const root = document.getElementById("sheet-root");
    mountSheetShell();
    root.setAttribute("aria-hidden", "false");
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        if (state.sheetOpen) root.dataset.open = "true";
      });
    });
  }

  function closeSheet() {
    if (!state.sheetOpen) return;
    state.sheetOpen = false;
    const root = document.getElementById("sheet-root");
    root.dataset.open = "false";
    root.setAttribute("aria-hidden", "true");
    const gen = ++state.sheetGen;
    setTimeout(() => {
      if (state.sheetGen === gen && !state.sheetOpen) {
        root.textContent = "";
      }
    }, 200);
  }

  function switchSheetTab(tab) {
    if (state.sheetTab === tab && document.getElementById("sheet-content")?.childNodes.length) {
      return;
    }
    state.sheetTab = tab;
    const root = document.getElementById("sheet-root");
    root.querySelectorAll(".sheet-nav-btn").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.tab === tab);
    });
    const titleNode = document.getElementById("sheet-title");
    if (titleNode) titleNode.textContent = tr().sheetTabs[tab] || "";
    renderSheetContent({ animate: true });
  }

  function updateSheetLabelsInPlace() {
    const t = tr();
    const navTitle = document.getElementById("sheet-nav-title");
    if (navTitle) navTitle.textContent = pickText("Workspace", "工作台管理");
    const titleNode = document.getElementById("sheet-title");
    if (titleNode) titleNode.textContent = t.sheetTabs[state.sheetTab] || "";
    document.querySelectorAll("#sheet-root .sheet-nav-btn").forEach((btn) => {
      const span = btn.querySelector("span");
      if (span && btn.dataset.tab) span.textContent = t.sheetTabs[btn.dataset.tab] || "";
    });
  }

  function mountSheetShell() {
    const root = document.getElementById("sheet-root");
    root.textContent = "";
    const t = tr();
    const tabs = [
      { id: "marketplace", icon: "market", label: t.sheetTabs.marketplace },
      { id: "agents", icon: "bolt", label: t.sheetTabs.agents },
      { id: "teams", icon: "agents", label: t.sheetTabs.teams },
      { id: "appearance", icon: "appearance", label: t.sheetTabs.appearance },
      { id: "budget", icon: "budget", label: t.sheetTabs.budget },
      { id: "general", icon: "settings", label: t.sheetTabs.general },
    ];
    const win = el("div", { class: "sheet-window" }, [
      el("nav", { class: "sheet-nav" }, [
        el("div", { id: "sheet-nav-title", class: "sheet-nav-title", text: pickText("Workspace", "工作台管理") }),
        ...tabs.map((item) =>
          el("button", {
            type: "button",
            class: `sheet-nav-btn ${state.sheetTab === item.id ? "active" : ""}`,
            "data-tab": item.id,
            onClick: () => switchSheetTab(item.id),
          }, [svgIcon(item.icon, 15), el("span", { text: item.label })])
        ),
      ]),
      el("div", { class: "sheet-body" }, [
        el("div", { class: "sheet-head" }, [
          el("h2", { id: "sheet-title", class: "sheet-title", text: t.sheetTabs[state.sheetTab] || "" }),
          el("button", { type: "button", class: "icon-btn", "aria-label": pickText("Close", "关闭"), onClick: closeSheet }, [svgIcon("close", 15)]),
        ]),
        el("div", { id: "sheet-content", class: "sheet-content" }),
      ]),
    ]);
    root.appendChild(win);
    root.onclick = (e) => { if (e.target === root) closeSheet(); };
    renderSheetContent();
  }

  function renderSheetContent(opts = {}) {
    const { animate = false, preserveScroll = false } = opts;
    const mount = document.getElementById("sheet-content");
    if (!mount || !state.boot) return;
    const prevScroll = preserveScroll ? mount.scrollTop : 0;
    if (animate) mount.classList.add("switching");
    mount.textContent = "";
    switch (state.sheetTab) {
      case "marketplace":
        renderSheetMarketplace(mount);
        break;
      case "agents":
        renderSheetAgents(mount);
        break;
      case "teams":
        renderSheetTeams(mount);
        break;
      case "appearance":
        renderSheetAppearance(mount);
        break;
      case "budget":
        renderSheetBudget(mount);
        break;
      case "general":
        renderSheetGeneral(mount);
        break;
    }
    if (preserveScroll) {
      mount.scrollTop = prevScroll;
    } else {
      mount.scrollTop = 0;
    }
    if (animate) {
      requestAnimationFrame(() => {
        mount.classList.remove("switching");
      });
    }
  }

  /* ---- Sheet 1: Marketplace ---- */
  function renderSheetMarketplace(mount) {
    const t = tr();
    const mkt = state.boot.marketplace;
    const instMap = installedMap();
    const gridMount = el("div", { class: "stack" });

    const cats = [
      { id: "all", label: pickText("All", "全部") },
      { id: "installed", label: `${pickText("Installed", "已装")} (${mkt.installed.length})` },
      { id: "agent", label: pickText("Agents", "助手") },
      { id: "team_pack", label: t.kindLabels.team_pack },
      { id: "skill", label: t.kindLabels.skill },
      { id: "workflow", label: t.kindLabels.workflow },
      { id: "theme", label: t.kindLabels.theme },
      { id: "sources", label: `${pickText("Sources", "市场源")} (${mkt.sources.length})` },
    ];

    const searchIn = el("input", {
      class: "input",
      value: state.mktQuery,
      placeholder: pickText("Search extensions…", "搜索插件、技能、主题或模板…"),
      style: { flex: "1", minWidth: "180px" },
      onInput: (e) => {
        state.mktQuery = e.target.value;
        populateMktGrid(gridMount, mkt, instMap);
      },
    });

    const renderMktBody = () => {
      gridMount.textContent = "";
      if (state.mktCategory === "sources") {
        renderSourcesList(gridMount, mkt.sources || []);
      } else {
        populateMktGrid(gridMount, mkt, instMap);
      }
    };

    const segBar = el(
      "div",
      { class: "segmented" },
      cats.map((c) =>
        el("button", {
          type: "button",
          class: `seg-btn ${state.mktCategory === c.id ? "active" : ""}`,
          "data-cat": c.id,
          text: c.label,
          onClick: () => {
            if (state.mktCategory === c.id) return;
            state.mktCategory = c.id;
            segBar.querySelectorAll(".seg-btn").forEach((btn) => {
              btn.classList.toggle("active", btn.dataset.cat === c.id);
            });
            renderMktBody();
          },
        })
      )
    );

    mount.appendChild(
      el("div", { class: "stack" }, [
        el("div", { class: "muted", style: { fontSize: "13px" }, text: pickText("100% opt-in. Nothing installs or syncs without your confirmation.", "全部由你自行决定：默认零预装、不偷偷联网，自由添加万物扩展。") }),
        el("div", { style: { display: "flex", alignItems: "center", gap: "8px" } }, [
          searchIn,
          el("button", {
            type: "button",
            class: "btn btn-prominent btn-sm",
            style: { flexShrink: "0" },
            text: pickText("+ Add / Create", "+ 新建 / 导入"),
            onClick: () => openAddExtensionModal("create"),
          }),
        ]),
        segBar,
        gridMount,
      ])
    );

    renderMktBody();
  }

  function populateMktGrid(mount, mkt, instMap) {
    mount.textContent = "";
    const t = tr();
    const entries = [];
    const seen = new Set();
    for (const inst of mkt.installed || []) {
      seen.add(inst.manifest.id);
      entries.push({ manifest: inst.manifest, origin: inst.source_origin, installed: inst });
    }
    for (const item of mkt.builtin || []) {
      if (!seen.has(item.id)) {
        seen.add(item.id);
        entries.push({ manifest: item, origin: "builtin", installed: null });
      }
    }
    for (const src of mkt.sources || []) {
      const origin = src.is_remote ? "remote" : "local";
      for (const item of src.cached_extensions || []) {
        if (!seen.has(item.id)) {
          seen.add(item.id);
          entries.push({ manifest: item, origin, installed: instMap.get(item.id) || null });
        }
      }
    }

    const q = state.mktQuery.trim().toLowerCase();
    const filtered = entries.filter(({ manifest, installed }) => {
      if (state.mktCategory === "installed" && !installed) return false;
      if (state.mktCategory === "agent" && !["agent_adapter", "custom_agent"].includes(manifest.kind)) return false;
      if (!["all", "installed", "agent"].includes(state.mktCategory) && manifest.kind !== state.mktCategory) return false;
      if (!q) return true;
      return `${manifest.id} ${manifest.name} ${manifest.name_zh} ${manifest.summary} ${manifest.summary_zh}`.toLowerCase().includes(q);
    });

    if (!filtered.length) {
      mount.appendChild(el("div", { class: "empty-box", text: pickText("No extensions match.", "该分类下暂无匹配扩展。") }));
      return;
    }

    mount.appendChild(
      el(
        "div",
        { class: "grid-2" },
        filtered.map(({ manifest, origin, installed }) =>
          el("div", { class: "mkt-item" }, [
            el("div", { class: "stack", style: { gap: "6px" } }, [
              el("div", { style: { display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: "8px" } }, [
                el("div", {}, [
                  el("div", { style: { fontWeight: "600", fontSize: "14px" }, text: pickText(manifest.name, manifest.name_zh) }),
                  el("div", { class: "muted mono", style: { fontSize: "11px" }, text: `${t.kindLabels[manifest.kind] || manifest.kind} · ${t.originLabels[origin] || origin}` }),
                ]),
                installed
                  ? el("button", {
                      type: "button",
                      class: "apple-switch",
                      role: "switch",
                      "aria-checked": String(installed.enabled),
                      onClick: async (e) => {
                        const btn = e.currentTarget;
                        const next = !installed.enabled;
                        installed.enabled = next;
                        btn.setAttribute("aria-checked", String(next));
                        renderSidebarDock();
                        try {
                          const res = await apiPost("/api/marketplace/toggle", { id: manifest.id, enabled: next });
                          if (res?.appearance && state.boot?.marketplace) {
                            state.boot.marketplace.appearance = res.appearance;
                            withSmoothThemeTransition(() => {
                              applyAppearance();
                              updateThemeToggleBtn();
                            });
                          }
                        } catch (err) {
                          installed.enabled = !next;
                          btn.setAttribute("aria-checked", String(!next));
                          renderSidebarDock();
                          toast(err.message, "err");
                        }
                      },
                    })
                  : null,
              ]),
              el("div", { class: "muted", style: { fontSize: "12.5px" }, text: pickText(manifest.summary, manifest.summary_zh) }),
            ]),
            el("div", { class: "btn-row", style: { justifyContent: "space-between" } }, [
              el("div", { class: "btn-row" }, [
                !installed
                  ? el("button", {
                      type: "button",
                      class: "btn btn-sm btn-prominent",
                      text: t.install,
                      onClick: () => openInstallExtensionConfirm(manifest, origin),
                    })
                  : ["team_pack", "workflow", "theme"].includes(manifest.kind)
                    ? el("button", {
                        type: "button",
                        class: "btn btn-sm",
                        text: t.apply,
                        onClick: async () => {
                          if (manifest.kind === "theme") {
                            await updateAppearanceOptimistic({ active_theme: manifest.id, accent: null });
                            toast(pickText("Theme applied.", "主题已应用。"));
                          } else if (manifest.kind === "team_pack") {
                            openTeamEditorModal(null, manifest);
                          } else if (manifest.kind === "workflow") {
                            const teams = state.boot.profiles || [];
                            if (!teams.length) {
                              toast(pickText("Create a team first.", "请先新建一个团队再套用流程模板。"), "err");
                              switchSheetTab("teams");
                              return;
                            }
                            state.target = { type: "team", name: teams[0].name };
                            state.teamMode = "multi";
                            const roles = getSelectedTeamRoles();
                            state.teamSteps = manifest.payload.steps.map((s, i) => ({
                              id: s.id,
                              agent_id: roles.includes(s.role_hint) ? s.role_hint : roles[i % roles.length] || roles[0],
                              goal: s.goal_template,
                              depends_on: [...(s.depends_on || [])],
                              handoff_from: [...(s.handoff_from || [])],
                            }));
                            closeSheet();
                            replaceComposerInPlace();
                            toast(pickText("Workflow loaded in composer.", "流程模板已载入输入框。"));
                          }
                        },
                      })
                    : null,
                installed
                  ? el("button", {
                      type: "button",
                      class: "btn btn-sm btn-destructive",
                      text: t.uninstall,
                      onClick: () => handleUninstallExtension(manifest.id, false),
                    })
                  : null,
              ]),
              el("button", {
                type: "button",
                class: "btn btn-sm btn-plain",
                text: t.export,
                onClick: () => downloadJson(`${manifest.id}.dagtie-ext.json`, manifest),
              }),
            ]),
          ])
        )
      )
    );
  }

  function renderSourcesList(mount, sources) {
    mount.appendChild(
      el("div", { class: "btn-row", style: { justifyContent: "flex-end" } }, [
        el("button", {
          type: "button",
          class: "btn btn-sm btn-prominent",
          text: pickText("+ Add Source", "+ 添加市场源"),
          onClick: () => openAddExtensionModal("source"),
        }),
      ])
    );
    if (!sources.length) {
      mount.appendChild(el("div", { class: "empty-box", text: pickText("No custom sources added yet.", "尚未添加自定义插件市场源。") }));
      return;
    }
    const list = el("div", { class: "grouped-list" });
    for (const src of sources) {
      list.appendChild(
        el("div", { class: "grouped-row" }, [
          el("div", { style: { minWidth: 0 } }, [
            el("div", { style: { fontWeight: "600", fontSize: "13.5px" }, text: `${src.name} (${src.cached_extensions?.length || 0})` }),
            el("div", { class: "mono muted", style: { overflow: "hidden", textOverflow: "ellipsis" }, text: src.location }),
          ]),
          el("div", { class: "btn-row" }, [
            el("button", { type: "button", class: "btn btn-sm btn-prominent", text: pickText("Sync", "同步"), onClick: () => confirmSyncSource(src) }),
            el("button", {
              type: "button",
              class: "btn btn-sm btn-destructive",
              text: tr().delete,
              onClick: async () => {
                await apiPost("/api/marketplace/sources/remove", { id: src.id });
                await refreshBootstrap(true);
              },
            }),
          ]),
        ])
      );
    }
    mount.appendChild(list);
  }

  /* ---- Sheet 2: Local Agents ---- */
  function renderSheetAgents(mount) {
    const a = state.boot.agents;
    const installable = a.needs_adapter.filter((x) => x.adapter_package);
    mount.appendChild(
      el("div", { class: "stack" }, [
        el("div", { class: "btn-row", style: { justifyContent: "space-between" } }, [
          el("span", { class: "muted", style: { fontSize: "13px" }, text: pickText("Auto-detected coding agents on this machine.", "自动扫描本机已安装的编程助手，选好即可在主对话区直接沟通。") }),
          el("div", { class: "btn-row" }, [
            el("button", {
              type: "button",
              class: "btn btn-sm",
              text: pickText("Re-scan", "重新扫描"),
              onClick: async () => {
                try {
                  state.boot.agents = await apiGet("/api/agents/scan");
                  ensureDefaultTarget();
                  renderSidebarDock();
                  renderSheetContent({ preserveScroll: true });
                  toast(pickText("Local agents refreshed.", "已完成本机助手重新扫描。"));
                } catch (e) {
                  toast(e.message, "err");
                }
              },
            }),
            el("button", { type: "button", class: "btn btn-sm btn-prominent", text: pickText("+ Register Custom", "+ 添加自定义助手"), onClick: () => openRegisterCustomAgentModal() }),
          ]),
        ]),

        el("div", {}, [
          el("div", { class: "section-label", text: `${pickText("Ready to Chat", "已就绪可直连")} (${a.ready.length})` }),
          a.ready.length
            ? el(
                "div",
                { class: "grouped-list" },
                a.ready.map((item) =>
                  el("div", { class: "grouped-row" }, [
                    el("div", {}, [
                      el("div", { style: { fontWeight: "600" }, text: item.label }),
                      el("div", { class: "mono muted", text: item.command }),
                    ]),
                    el("div", { class: "btn-row" }, [
                      el("span", { class: "pill pill-ok", text: pickText("Ready", "可直连") }),
                      el("button", {
                        type: "button",
                        class: "btn btn-sm",
                        text: pickText("Chat", "去对话"),
                        onClick: () => {
                          state.target = { type: "agent", id: item.id, label: item.label };
                          closeSheet();
                          replaceComposerInPlace();
                        },
                      }),
                    ]),
                  ])
                )
              )
            : el("div", { class: "empty-box", text: pickText("No ready local agents detected.", "未识别到可直连的本机助手。") }),
        ]),

        a.needs_adapter.length
          ? el("div", {}, [
              el("div", { style: { display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: "8px" } }, [
                el("div", { class: "section-label", style: { margin: 0 }, text: `${pickText("Needs Official Adapter", "需安装官方适配器")} (${a.needs_adapter.length})` }),
                installable.length
                  ? el("button", { type: "button", class: "btn btn-sm btn-prominent", text: pickText("Install All Official", "同意并全部安装"), onClick: () => openAdapterInstallModal(installable) })
                  : null,
              ]),
              el(
                "div",
                { class: "grouped-list" },
                a.needs_adapter.map((c) =>
                  el("div", { class: "grouped-row" }, [
                    el("div", {}, [
                      el("div", { style: { fontWeight: "600" }, text: c.label }),
                      el("div", { class: "muted", style: { fontSize: "12px" }, text: pickText(c.note_en, c.note_zh) }),
                    ]),
                    c.adapter_package
                      ? el("button", { type: "button", class: "btn btn-sm", text: pickText("Install", "安装适配器"), onClick: () => openAdapterInstallModal([c]) })
                      : el("span", { class: "pill", text: pickText("No ACP yet", "暂不支持") }),
                  ])
                )
              ),
            ])
          : null,
      ])
    );
  }

  /* ---- Sheet 3: Teams & Roles ---- */
  function renderSheetTeams(mount) {
    const profiles = state.boot.profiles || [];
    mount.appendChild(
      el("div", { class: "stack" }, [
        el("div", { class: "btn-row", style: { justifyContent: "space-between" } }, [
          el("span", { class: "muted", style: { fontSize: "13px" }, text: pickText("Combine local agents and online models into reusable multi-role teams.", "把多个本机助手和在线模型编成团队，在主对话区一键发起协作。") }),
          el("button", { type: "button", class: "btn btn-sm btn-prominent", text: pickText("+ New Team", "+ 新建团队"), onClick: () => openTeamEditorModal(null) }),
        ]),
        profiles.length
          ? el(
              "div",
              { class: "grouped-list" },
              profiles.map((p) =>
                el("div", { class: "grouped-row" }, [
                  el("div", {}, [
                    el("div", { style: { fontWeight: "600" }, text: p.name }),
                    el("div", {
                      class: "muted",
                      style: { fontSize: "12px" },
                      text: `${Object.keys(p.config.agents || {}).join(" · ")} · ${pickText("Parallel", "并行")} ${p.config.max_parallel}`,
                    }),
                  ]),
                  el("div", { class: "btn-row" }, [
                    el("button", {
                      type: "button",
                      class: "btn btn-sm btn-prominent",
                      text: pickText("Use", "去对话"),
                      onClick: () => {
                        state.target = { type: "team", name: p.name };
                        closeSheet();
                        replaceComposerInPlace();
                      },
                    }),
                    el("button", { type: "button", class: "btn btn-sm", text: tr().edit, onClick: () => openTeamEditorModal(p) }),
                    el("button", { type: "button", class: "btn btn-sm btn-destructive", text: tr().delete, onClick: () => confirmDeleteTeam(p.name) }),
                  ]),
                ])
              )
            )
          : el("div", { class: "empty-box", text: pickText("No teams saved yet.", "还没有保存的团队。") }),
      ])
    );
  }

  /* ---- Sheet 4: Appearance & Wallpaper ---- */
  function syncAppearanceControlsInPlace() {
    const app = state.boot?.marketplace?.appearance || {};
    document.querySelectorAll("#sheet-content [data-theme-id]").forEach((btn) => {
      btn.classList.toggle("btn-prominent", btn.dataset.themeId === app.active_theme);
    });
    document.querySelectorAll("#sheet-content [data-accent-hex]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.accentHex === app.accent);
    });
    const resetBtn = document.getElementById("btn-accent-reset");
    if (resetBtn) resetBtn.classList.toggle("hidden", !app.accent);
    const opLabel = document.getElementById("appearance-opacity-label");
    if (opLabel) {
      opLabel.textContent = `${pickText("Surface Opacity", "界面背景不透明度")} (${app.glass_opacity ?? 88}%)`;
    }
    const opSlider = document.getElementById("appearance-opacity-slider");
    if (opSlider && document.activeElement !== opSlider) {
      opSlider.value = String(app.glass_opacity ?? 88);
    }
  }

  function renderSheetAppearance(mount) {
    const app = state.boot.marketplace?.appearance || {};
    const themes = allThemes();
    const swatches = ["#0a84ff", "#30d158", "#ff9f0a", "#bf5af2", "#ff375f", "#64d2ff"];

    const fileIn = el("input", {
      type: "file",
      accept: "image/png,image/jpeg,image/webp",
      class: "hidden",
      onChange: (e) => {
        const f = e.target.files?.[0];
        if (!f) return;
        if (f.size > 2 * 1024 * 1024) {
          toast(pickText("Wallpaper must be 2 MB or smaller.", "壁纸请控制在 2 MB 以内。"), "err");
          return;
        }
        const r = new FileReader();
        r.onload = async () => {
          try {
            const saved = await apiPost("/api/marketplace/wallpaper", { data_url: String(r.result || "") });
            state.wallpaperBust += 1;
            if (saved && state.boot?.marketplace) state.boot.marketplace.appearance = saved;
            applyAppearance();
            renderSheetContent({ preserveScroll: true });
            toast(pickText("Wallpaper updated.", "壁纸已生效。"));
          } catch (err) {
            toast(err.message, "err");
          }
        };
        r.readAsDataURL(f);
      },
    });

    const opacityLabel = el("span", {
      id: "appearance-opacity-label",
      text: `${pickText("Surface Opacity", "界面背景不透明度")} (${app.glass_opacity ?? 88}%)`,
    });

    mount.appendChild(
      el("div", { class: "stack" }, [
        el("div", {}, [
          el("div", { class: "section-label", text: pickText("Theme", "主题配色") }),
          el("div", { class: "grouped-list" }, [
            el("div", { class: "grouped-row" }, [
              el("div", { class: "btn-row" }, themes.map((th) =>
                el("button", {
                  type: "button",
                  class: `btn btn-sm ${app.active_theme === th.id ? "btn-prominent" : ""}`,
                  "data-theme-id": th.id,
                  text: pickText(th.name, th.name_zh),
                  onClick: () => updateAppearanceOptimistic({ active_theme: th.id, accent: null }),
                })
              )),
            ]),
            el("div", { class: "grouped-row" }, [
              el("span", { text: pickText("Accent Color", "强调色") }),
              el("div", { class: "btn-row" }, [
                ...swatches.map((hex) =>
                  el("button", {
                    type: "button",
                    class: `swatch ${app.accent === hex ? "active" : ""}`,
                    "data-accent-hex": hex,
                    style: { background: hex },
                    onClick: () => updateAppearanceOptimistic({ accent: hex }),
                  })
                ),
                el("button", {
                  id: "btn-accent-reset",
                  type: "button",
                  class: `btn btn-sm btn-plain ${app.accent ? "" : "hidden"}`,
                  text: pickText("Reset", "默认"),
                  onClick: () => updateAppearanceOptimistic({ accent: null }),
                }),
              ]),
            ]),
          ]),
        ]),

        el("div", {}, [
          el("div", { class: "section-label", text: pickText("Background Wallpaper & Translucency", "背景壁纸与毛玻璃透明度") }),
          el("div", { class: "grouped-list" }, [
            el("div", { class: "grouped-row" }, [
              el("div", {}, [
                el("div", { text: pickText("Local Wallpaper", "本地背景壁纸") }),
                el("div", { class: "muted", style: { fontSize: "12px" }, text: pickText("Stored privately on your machine (PNG/JPG/WebP ≤ 2MB)", "私密保存在你本机，不上传云端（最大 2MB）") }),
              ]),
              el("div", { class: "btn-row" }, [
                fileIn,
                el("button", { type: "button", class: "btn btn-sm", text: pickText("Choose Image…", "选择图片…"), onClick: () => fileIn.click() }),
                app.has_wallpaper
                  ? el("button", {
                      type: "button",
                      class: "btn btn-sm btn-destructive",
                      text: pickText("Clear", "清除"),
                      onClick: async () => {
                        try {
                          const saved = await apiPost("/api/marketplace/wallpaper", { data_url: null });
                          if (saved && state.boot?.marketplace) state.boot.marketplace.appearance = saved;
                          applyAppearance();
                          renderSheetContent({ preserveScroll: true });
                        } catch (err) {
                          toast(err.message, "err");
                        }
                      },
                    })
                  : null,
              ]),
            ]),
            el("div", { class: "grouped-row" }, [
              opacityLabel,
              el("input", {
                id: "appearance-opacity-slider",
                type: "range",
                min: "40",
                max: "100",
                value: String(app.glass_opacity ?? 88),
                onInput: (e) => {
                  const v = Number(e.target.value);
                  opacityLabel.textContent = `${pickText("Surface Opacity", "界面背景不透明度")} (${v}%)`;
                  document.documentElement.style.setProperty("--glass-alpha", String(v / 100));
                  if (state.boot?.marketplace?.appearance) {
                    state.boot.marketplace.appearance.glass_opacity = v;
                  }
                },
                onChange: async (e) => {
                  try {
                    const saved = await apiPost("/api/marketplace/appearance", { glass_opacity: Number(e.target.value) });
                    if (saved && state.boot?.marketplace) state.boot.marketplace.appearance = saved;
                  } catch (err) {
                    toast(err.message, "err");
                  }
                },
              }),
            ]),
          ]),
        ]),
      ])
    );
  }

  /* ---- Sheet 5: Budget & Health ---- */
  function renderSheetBudget(mount) {
    const b = state.boot;
    const budgets = b.budgets?.items || [];
    mount.appendChild(
      el("div", { class: "stack" }, [
        el("div", {}, [
          el("div", { style: { display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: "8px" } }, [
            el("div", { class: "section-label", style: { margin: 0 }, text: pickText("Local USD Spending Caps", "本地美元预算账户") }),
            b.budgets?.available
              ? el("button", { type: "button", class: "btn btn-sm btn-prominent", disabled: !b.workspace.is_git, text: pickText("+ New Budget", "+ 新建预算"), onClick: () => openCreateBudgetModal() })
              : null,
          ]),
          budgets.length
            ? el(
                "div",
                { class: "grouped-list" },
                budgets.map(({ name, report }) => {
                  const spent = Number(report?.spent_nusd || 0);
                  const cap = Number(report?.state?.policy?.project_nusd || 0);
                  const pct = cap > 0 ? Math.min(100, Math.round((spent / cap) * 100)) : 0;
                  return el("div", { class: "grouped-row", style: { flexDirection: "column", alignItems: "stretch", gap: "8px" } }, [
                    el("div", { style: { display: "flex", justifyContent: "space-between" } }, [
                      el("strong", { class: "mono", text: name }),
                      el("span", { class: "mono muted", text: `${formatUsd(spent)} / ${formatUsd(cap)}` }),
                    ]),
                    el("div", { class: "meter" }, [el("div", { class: "meter-fill", style: { width: `${pct}%` } })]),
                  ]);
                })
              )
            : el("div", { class: "empty-box", text: pickText("No local budgets in this project yet.", "当前项目下还没有创建本地美元预算。") }),
        ]),

        el("div", {}, [
          el("div", { class: "section-label", text: pickText("Context & Cache Health", "上下文与缓存体检") }),
          b.local_runs?.length
            ? el("div", { class: "stack", style: { gap: "10px" } }, [
                el("div", { class: "btn-row" }, b.local_runs.map((r) =>
                  el("button", {
                    type: "button",
                    class: `btn btn-sm ${state.healthSelection?.name === r.name ? "btn-prominent" : ""}`,
                    text: `${r.name} (${r.scope})`,
                    onClick: async () => {
                      state.healthSelection = r;
                      state.healthReport = await apiGet(`/api/health?scope=${encodeURIComponent(r.scope)}&name=${encodeURIComponent(r.name)}`);
                      renderSheetContent();
                    },
                  })
                )),
                state.healthReport ? el("pre", { class: "log-box", text: JSON.stringify(state.healthReport, null, 2) }) : null,
              ])
            : el("div", { class: "empty-box", text: pickText("No team runs recorded in this repo yet.", "当前仓库暂无可体检的团队运行记录。") }),
        ]),
      ])
    );
  }

  /* ---- Sheet 6: General & Env Readiness ---- */
  function renderSheetGeneral(mount) {
    const b = state.boot;
    mount.appendChild(
      el("div", { class: "stack" }, [
        el("div", {}, [
          el("div", { class: "section-label", text: pickText("Language & Workspace", "语言与项目索引") }),
          el("div", { class: "grouped-list" }, [
            el("div", { class: "grouped-row" }, [
              el("span", { text: pickText("Interface Language", "界面语言") }),
              el("div", { class: "segmented" }, [
                el("button", { type: "button", class: `seg-btn ${state.lang === "zh" ? "active" : ""}`, text: "简体中文", onClick: async () => { await apiPost("/api/language", { language: "zh" }); await refreshBootstrap(true); } }),
                el("button", { type: "button", class: `seg-btn ${state.lang === "en" ? "active" : ""}`, text: "English", onClick: async () => { await apiPost("/api/language", { language: "en" }); await refreshBootstrap(true); } }),
              ]),
            ]),
            el("div", { class: "grouped-row" }, [
              el("div", {}, [
                el("div", { text: pickText("Active Folder", "当前项目目录") }),
                el("div", { class: "mono muted", text: b.workspace.path }),
              ]),
              el("div", { class: "btn-row" }, [
                el("button", { type: "button", class: "btn btn-sm", text: tr().switchFolder, onClick: openSwitchFolderModal }),
                el("button", {
                  type: "button",
                  class: "btn btn-sm",
                  text: pickText("Remember", "加入历史"),
                  onClick: async () => {
                    await apiPost("/api/projects/remember", {});
                    toast(pickText("Project remembered.", "已记住当前目录。"));
                    await refreshBootstrap(true);
                  },
                }),
              ]),
            ]),
          ]),
        ]),

        el("div", {}, [
          el("div", { class: "section-label", text: pickText("Environment Variable Readiness", "在线模型环境变量自检") }),
          b.env_readiness.length
            ? el(
                "div",
                { class: "grouped-list" },
                b.env_readiness.map((ev) =>
                  el("div", { class: "grouped-row" }, [
                    el("span", { class: "mono", text: ev.name }),
                    el("span", { class: `pill ${ev.is_set ? "pill-ok" : "pill-warn"}`, text: ev.is_set ? pickText("Set", "已配置") : pickText("Missing", "未配置") }),
                  ])
                )
              )
            : el("div", { class: "empty-box", text: pickText("No online model env vars configured.", "暂未配置在线模型环境变量。") }),
        ]),

        b.projects?.length
          ? el("div", {}, [
              el("div", { class: "section-label", text: pickText("Indexed Projects", "已记录的历史项目") }),
              el(
                "div",
                { class: "grouped-list" },
                b.projects.map((p) =>
                  el("div", { class: "grouped-row" }, [
                    el("div", { style: { minWidth: 0 } }, [
                      el("div", { class: "mono", style: { overflow: "hidden", textOverflow: "ellipsis" }, text: p.path }),
                      el("div", { class: "muted", style: { fontSize: "11.5px" }, text: formatAge(p.last_used_ms) }),
                    ]),
                    el("div", { class: "btn-row" }, [
                      el("button", {
                        type: "button",
                        class: "btn btn-sm",
                        text: pickText("Open", "切换"),
                        onClick: async () => {
                          await apiPost("/api/workspace/select", { path: p.path });
                          await refreshBootstrap(true);
                        },
                      }),
                      el("button", {
                        type: "button",
                        class: "btn btn-sm btn-destructive",
                        text: pickText("Forget", "移除"),
                        onClick: async () => {
                          await apiPost("/api/projects/forget", { path: p.path });
                          await refreshBootstrap(true);
                        },
                      }),
                    ]),
                  ])
                )
              ),
            ])
          : null,
      ])
    );
  }

  /* ==================== REUSABLE MODALS ==================== */
  function closeModal() {
    const root = document.getElementById("modal-root");
    if (!root || root.dataset.open !== "true") return;
    root.dataset.open = "false";
    root.setAttribute("aria-hidden", "true");
    const gen = ++state.modalGen;
    setTimeout(() => {
      if (state.modalGen === gen && root.dataset.open !== "true") {
        root.textContent = "";
      }
    }, 180);
  }

  function openModal(title, bodyNode, buttons = []) {
    const root = document.getElementById("modal-root");
    state.modalGen += 1;
    root.textContent = "";
    const close = () => closeModal();
    const card = el("div", { class: "modal-card" }, [
      el("div", { class: "modal-head" }, [
        el("h3", { class: "modal-title", text: title }),
        el("button", { type: "button", class: "icon-btn", onClick: close }, [svgIcon("close", 15)]),
      ]),
      bodyNode,
      buttons.length
        ? el("div", { class: "modal-foot" }, buttons.map((b) =>
            el("button", {
              type: "button",
              class: `btn ${b.cls || ""}`,
              text: b.label,
              onClick: async () => {
                const res = await b.onClick?.(close);
                if (res !== false && b.autoClose !== false) close();
              },
            })
          ))
        : null,
    ]);
    root.appendChild(card);
    root.onclick = (e) => { if (e.target === root) close(); };
    root.setAttribute("aria-hidden", "false");
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        root.dataset.open = "true";
      });
    });
    return close;
  }

  function openSwitchFolderModal() {
    const b = state.boot;
    const input = el("input", { class: "input mono", value: b.workspace.path });
    const list = el("div", { class: "grouped-list" });
    for (const p of b.projects || []) {
      list.appendChild(
        el("div", { class: "grouped-row", style: { cursor: "pointer" }, onClick: () => (input.value = p.path) }, [
          el("span", { class: "mono", text: p.path }),
          el("span", { class: "muted", style: { fontSize: "12px" }, text: formatAge(p.last_used_ms) }),
        ])
      );
    }
    openModal(
      tr().switchFolder,
      el("div", { class: "stack" }, [
        el("div", { class: "field" }, [el("label", { text: pickText("Absolute directory path", "项目文件夹绝对路径") }), input]),
        b.projects?.length ? list : null,
      ]),
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().confirm,
          cls: "btn-prominent",
          onClick: async () => {
            try {
              await apiPost("/api/workspace/select", { path: input.value.trim() });
              toast(pickText("Switched folder.", "已切换项目目录。"));
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  function openAdapterInstallModal(list) {
    const pkgs = list.map((x) => x.adapter_package).filter(Boolean);
    const agree = el("input", { type: "checkbox" });
    openModal(
      pickText("Approve Official Adapter Install", "确认安装官方直连适配器"),
      el("div", { class: "stack" }, [
        el("div", { class: "muted", style: { fontSize: "13px" }, text: pickText("Installed privately into ~/.dagtie/adapters (no sudo, no global changes).", "将私密安装到 ~/.dagtie/adapters，不需要管理员权限，也不修改全局环境。") }),
        ...pkgs.map((p) => el("div", { class: "code-block" }, [el("pre", { text: p })])),
        el("label", { class: "check-row" }, [agree, el("span", { text: pickText("I approve downloading these official packages.", "我同意联网并私密安装以上官方适配器。") })]),
      ]),
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().install,
          cls: "btn-prominent",
          onClick: async () => {
            if (!agree.checked) {
              toast(pickText("Tick the confirmation box first.", "请先勾选同意确认框。"), "err");
              return false;
            }
            try {
              toast(pickText("Installing official adapter…", "正在下载安装，请稍候…"));
              await apiPost("/api/agents/install-adapters", { packages: pkgs, confirmed: true });
              toast(pickText("Installed! Ready to chat.", "安装成功，现在就能直接对话！"));
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  function openRegisterCustomAgentModal() {
    const idIn = el("input", { class: "input mono", placeholder: "my-agent" });
    const binIn = el("input", { class: "input mono", placeholder: "/usr/local/bin/my-agent" });
    const argsIn = el("input", { class: "input mono", value: "acp" });
    const timeoutIn = el("input", { class: "input", type: "number", value: "120" });
    const agree = el("input", { type: "checkbox" });
    openModal(
      pickText("Register Custom Local Agent", "添加自定义本机助手"),
      el("div", { class: "stack" }, [
        el("div", { class: "field-grid" }, [
          el("div", { class: "field" }, [el("label", { text: pickText("Agent ID", "助手代号") }), idIn]),
          el("div", { class: "field" }, [el("label", { text: pickText("Timeout (s)", "超时（秒）") }), timeoutIn]),
          el("div", { class: "field full" }, [el("label", { text: pickText("Absolute Executable Path", "程序绝对路径") }), binIn]),
          el("div", { class: "field full" }, [el("label", { text: pickText("Arguments", "启动参数") }), argsIn]),
        ]),
        el("label", { class: "check-row" }, [agree, el("span", { text: pickText("I trust this local executable and approve adding it privately.", "我信任该本机程序，同意写入私密配置。") })]),
      ]),
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().save,
          cls: "btn-prominent",
          onClick: async () => {
            if (!agree.checked) return false;
            try {
              await apiPost("/api/agents/register-custom", {
                id: idIn.value.trim(),
                binary: binIn.value.trim(),
                args: argsIn.value.trim().split(/\s+/).filter(Boolean),
                timeout_ms: Math.max(100, Math.min(600000, Number(timeoutIn.value || 120) * 1000)),
                confirmed: true,
              });
              toast(pickText("Registered.", "已注册自定义助手。"));
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  function openInstallExtensionConfirm(manifest, origin) {
    const agree = el("input", { type: "checkbox", checked: true });
    openModal(
      pickText(`Install "${manifest.name}"?`, `安装「${pickText(manifest.name, manifest.name_zh)}」？`),
      el("div", { class: "stack" }, [
        el("div", { class: "muted", text: pickText(manifest.summary, manifest.summary_zh) }),
        el("div", { class: "grouped-list" }, [
          el("div", { class: "grouped-row" }, [el("span", { class: "muted", text: pickText("Type", "类型") }), el("span", { text: tr().kindLabels[manifest.kind] || manifest.kind })]),
          el("div", { class: "grouped-row" }, [el("span", { class: "muted", text: pickText("Source", "来源") }), el("span", { text: tr().originLabels[origin] || origin })]),
          el("div", { class: "grouped-row" }, [el("span", { class: "muted", text: pickText("Permissions", "权限") }), el("span", { class: "mono", text: (manifest.permissions || []).join(", ") || "local" })]),
        ]),
        el("label", { class: "check-row" }, [agree, el("span", { text: pickText("I reviewed this extension and approve installing it.", "我已查看权限声明，确认安装。") })]),
      ]),
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().install,
          cls: "btn-prominent",
          onClick: async () => {
            if (!agree.checked) return false;
            try {
              await apiPost("/api/marketplace/install", { extension: manifest, source_origin: origin, confirmed: true });
              toast(pickText("Installed!", "安装成功！"));
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  async function handleUninstallExtension(id, force) {
    try {
      await apiPost("/api/marketplace/uninstall", { id, force });
      toast(pickText("Uninstalled.", "已卸载。"));
      await refreshBootstrap(true);
    } catch (e) {
      if (!force && e.message.includes("force")) {
        openModal(
          pickText("Referenced by Saved Team", "该助手仍被已保存团队使用"),
          el("p", { class: "muted", text: e.message }),
          [
            { label: tr().cancel, cls: "btn-plain" },
            { label: pickText("Force Uninstall", "仍要卸载"), cls: "btn-destructive", onClick: () => handleUninstallExtension(id, true) },
          ]
        );
      } else {
        toast(e.message, "err");
      }
    }
  }

  function confirmSyncSource(src) {
    openModal(
      pickText(`Sync "${src.name}"?`, `同步市场源「${src.name}」？`),
      el("div", { class: "stack" }, [
        el("div", { class: "muted", style: { fontSize: "13px" }, text: src.is_remote ? pickText("Fetches HTTPS catalog only (max 256 KiB). Nothing auto-installs.", "仅拉取目录供你挑选，绝不自动安装，且拦截网络源自定义程序。") : pickText("Reads local JSON catalog file.", "读取本地扩展目录文件。") }),
        el("div", { class: "code-block" }, [el("pre", { text: src.location })]),
      ]),
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: pickText("Sync Now", "确认同步"),
          cls: "btn-prominent",
          onClick: async () => {
            try {
              const res = await apiPost("/api/marketplace/sources/sync", { id: src.id, confirmed: true });
              toast(pickText(`Synced ${res.cached_extensions.length} item(s).`, `同步完成，共 ${res.cached_extensions.length} 个扩展。`));
              state.mktCategory = "all";
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  function openAddExtensionModal(initialTab = "create") {
    let tab = initialTab;
    let createKind = "skill";
    const body = el("div", { class: "stack" });
    const cId = el("input", { class: "input mono", placeholder: "my-ext" });
    const cName = el("input", { class: "input", placeholder: pickText("Name", "扩展名称") });
    const cSum = el("input", { class: "input", placeholder: pickText("Short summary", "用途说明") });
    const cPrompt = el("textarea", { class: "textarea", placeholder: pickText("Reusable skill prompt…", "可复用的技能提示词…") });
    const cBin = el("input", { class: "input mono", placeholder: "/usr/local/bin/my-agent" });
    const cArgs = el("input", { class: "input mono", value: "acp" });
    const cBg = el("input", { class: "input mono", value: "#161618" });
    const cSurf = el("input", { class: "input mono", value: "#1c1c1e" });
    const cAcc = el("input", { class: "input mono", value: "#0a84ff" });
    const cMode = el("select", { class: "select" }, [el("option", { value: "dark", text: pickText("Dark", "深色") }), el("option", { value: "light", text: pickText("Light", "浅色") })]);
    const impArea = el("textarea", { class: "textarea mono", style: { minHeight: "160px" }, placeholder: '{"v":1,"id":"...","version":"1.0.0","name":"...","summary":"...","kind":"skill","payload":{"prompt":"..."}}' });
    const srcName = el("input", { class: "input", placeholder: pickText("Community Catalog", "自定义市场源名称") });
    const srcLoc = el("input", { class: "input mono", placeholder: "https://.../catalog.json or /abs/path.json" });

    function redraw() {
      body.textContent = "";
      body.appendChild(
        el("div", { class: "segmented" }, [
          el("button", { type: "button", class: `seg-btn ${tab === "create" ? "active" : ""}`, text: pickText("Create", "现场自创"), onClick: () => { tab = "create"; redraw(); } }),
          el("button", { type: "button", class: `seg-btn ${tab === "import" ? "active" : ""}`, text: pickText("Import JSON", "导入文件"), onClick: () => { tab = "import"; redraw(); } }),
          el("button", { type: "button", class: `seg-btn ${tab === "source" ? "active" : ""}`, text: pickText("Add Source", "添加市场源"), onClick: () => { tab = "source"; redraw(); } }),
        ])
      );
      if (tab === "create") {
        const kSel = el("select", { class: "select", onChange: (e) => { createKind = e.target.value; redraw(); } }, [
          el("option", { value: "skill", text: tr().kindLabels.skill, selected: createKind === "skill" ? "selected" : null }),
          el("option", { value: "theme", text: tr().kindLabels.theme, selected: createKind === "theme" ? "selected" : null }),
          el("option", { value: "custom_agent", text: tr().kindLabels.custom_agent, selected: createKind === "custom_agent" ? "selected" : null }),
        ]);
        body.appendChild(
          el("div", { class: "field-grid" }, [
            el("div", { class: "field" }, [el("label", { text: pickText("Kind", "类型") }), kSel]),
            el("div", { class: "field" }, [el("label", { text: pickText("ID", "代号") }), cId]),
            el("div", { class: "field" }, [el("label", { text: pickText("Name", "名称") }), cName]),
            el("div", { class: "field" }, [el("label", { text: pickText("Summary", "简介") }), cSum]),
            createKind === "skill"
              ? el("div", { class: "field full" }, [el("label", { text: pickText("Prompt", "提示词内容") }), cPrompt])
              : createKind === "custom_agent"
                ? el("div", { class: "field-grid", style: { gridColumn: "1 / -1" } }, [
                    el("div", { class: "field full" }, [el("label", { text: pickText("Binary Path", "程序绝对路径") }), cBin]),
                    el("div", { class: "field full" }, [el("label", { text: pickText("Args", "参数") }), cArgs]),
                  ])
                : el("div", { class: "field-grid", style: { gridColumn: "1 / -1" } }, [
                    el("div", { class: "field" }, [el("label", { text: pickText("Mode", "明暗") }), cMode]),
                    el("div", { class: "field" }, [el("label", { text: pickText("Accent", "强调色") }), cAcc]),
                    el("div", { class: "field" }, [el("label", { text: pickText("Background", "背景色") }), cBg]),
                    el("div", { class: "field" }, [el("label", { text: pickText("Surface", "侧栏底色") }), cSurf]),
                  ]),
          ])
        );
      } else if (tab === "import") {
        const fi = el("input", {
          type: "file",
          accept: ".json",
          class: "hidden",
          onChange: (e) => {
            const f = e.target.files?.[0];
            if (!f) return;
            const r = new FileReader();
            r.onload = () => (impArea.value = String(r.result || ""));
            r.readAsText(f);
          },
        });
        body.appendChild(el("div", { class: "stack" }, [fi, el("button", { type: "button", class: "btn btn-sm", text: pickText("Choose .json…", "选择本地 .json 文件…"), onClick: () => fi.click() }), impArea]));
      } else {
        body.appendChild(el("div", { class: "stack" }, [
          el("div", { class: "field" }, [el("label", { text: pickText("Name", "市场源名称") }), srcName]),
          el("div", { class: "field" }, [el("label", { text: pickText("HTTPS URL or Local Path", "网络 https:// 地址或本机绝对路径") }), srcLoc]),
        ]));
      }
    }
    redraw();
    openModal(
      pickText("Add to Marketplace", "向插件市场自由添加"),
      body,
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().save,
          cls: "btn-prominent",
          onClick: async () => {
            try {
              if (tab === "source") {
                await apiPost("/api/marketplace/sources/add", { name: srcName.value.trim(), location: srcLoc.value.trim() });
                state.mktCategory = "sources";
                await refreshBootstrap(true);
                return;
              }
              let ext;
              if (tab === "import") {
                ext = JSON.parse(impArea.value.trim());
              } else {
                const id = cId.value.trim();
                const base = { v: 1, id, version: "1.0.0", name: cName.value.trim() || id, name_zh: cName.value.trim() || id, summary: cSum.value.trim() || "Custom extension", summary_zh: cSum.value.trim() || "自定义扩展", author: "User", tags: ["custom"], permissions: ["user_custom"] };
                if (createKind === "skill") ext = { ...base, kind: "skill", payload: { prompt: cPrompt.value.trim(), suggested_role: null } };
                else if (createKind === "custom_agent") ext = { ...base, kind: "custom_agent", payload: { registry_id: id, binary: cBin.value.trim(), args: cArgs.value.trim().split(/\s+/).filter(Boolean), timeout_ms: 120000 } };
                else {
                  const light = cMode.value === "light";
                  ext = { ...base, kind: "theme", payload: { mode: cMode.value, vars: { "--bg": cBg.value.trim(), "--surface": cSurf.value.trim(), "--surface-2": cSurf.value.trim(), "--border": light ? "rgba(60,60,67,0.16)" : "rgba(255,255,255,0.09)", "--text": light ? "#1d1d1f" : "#f5f5f7", "--muted": light ? "rgba(60,60,67,0.73)" : "rgba(235,235,245,0.68)", "--accent": cAcc.value.trim(), "--accent-2": cAcc.value.trim(), "--glow": "rgba(10,132,255,0.14)" } } };
                }
              }
              await apiPost("/api/marketplace/install", { extension: ext, source_origin: "local", confirmed: true });
              toast(pickText("Added!", "已添加并启用！"));
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  function confirmDeleteTeam(name) {
    openModal(
      pickText(`Delete "${name}"?`, `删除团队「${name}」？`),
      el("p", { class: "muted", text: pickText("Removes this team preset locally only.", "仅从本地配置移除，不影响项目文件。") }),
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().delete,
          cls: "btn-destructive",
          onClick: async () => {
            await apiPost("/api/profiles/delete", { name });
            await refreshBootstrap(true);
          },
        },
      ]
    );
  }

  function openTeamEditorModal(existing, prefillPack = null) {
    const b = state.boot;
    const readyAgents = b.agents?.ready || [];
    const managedAgents = b.agents?.managed_registry || [];
    const skills = enabledExtensions("skill");
    const draft = {
      name: existing ? existing.name : prefillPack ? prefillPack.id.replace(/^pack-/, "") : "my-team",
      max_parallel: existing ? existing.config.max_parallel : prefillPack?.payload?.max_parallel || 2,
      http_account: existing?.config?.http_account || "",
      roles: [],
    };
    if (existing) {
      for (const [id, cfg] of Object.entries(existing.config.agents || {})) {
        if (cfg.backend === "http") {
          draft.roles.push({ id, backend: "http", role: cfg.role, model: cfg.profile?.model || "gpt-4.1-mini", url_env: cfg.url_env, key_env: cfg.key_env, window: cfg.profile?.window || 128000, context_k: cfg.profile?.context_k || 16, output: cfg.profile?.output || 1024, input_limit: cfg.profile?.input_limit || 64000, timeout_ms: cfg.timeout_ms || 90000 });
        } else {
          draft.roles.push({ id, backend: "acp", role: cfg.role, agent_pick: cfg.registry_id, timeout_ms: cfg.timeout_ms || 120000 });
        }
      }
    } else if (prefillPack?.payload?.roles) {
      for (const r of prefillPack.payload.roles) {
        const match = readyAgents.find((a) => a.id === r.preferred_agent) || readyAgents[0];
        draft.roles.push(match ? { id: r.id, backend: "acp", role: r.role, agent_pick: match.id, timeout_ms: 120000 } : { id: r.id, backend: "http", role: r.role, model: "gpt-4.1-mini", url_env: "OPENAI_BASE_URL", key_env: "OPENAI_API_KEY", window: 128000, context_k: 16, output: 1024, input_limit: 64000, timeout_ms: 90000 });
      }
    } else {
      const first = readyAgents[0];
      draft.roles.push(first ? { id: "frontend", backend: "acp", role: "Implement clean changes carefully.", agent_pick: first.id, timeout_ms: 120000 } : { id: "assistant", backend: "http", role: "Assist cleanly.", model: "gpt-4.1-mini", url_env: "OPENAI_BASE_URL", key_env: "OPENAI_API_KEY", window: 128000, context_k: 16, output: 1024, input_limit: 64000, timeout_ms: 90000 });
    }

    const box = el("div", { class: "stack" });
    function redraw() {
      box.textContent = "";
      const pSel = el("select", { class: "select", onChange: (e) => (draft.max_parallel = Number(e.target.value)) });
      for (const n of [1, 2, 3, 4]) pSel.appendChild(el("option", { value: String(n), text: String(n), selected: draft.max_parallel === n ? "selected" : null }));
      box.appendChild(el("div", { class: "field-grid" }, [
        el("div", { class: "field" }, [el("label", { text: pickText("Team Name", "团队名称") }), el("input", { class: "input mono", value: draft.name, onInput: (e) => (draft.name = e.target.value) })]),
        el("div", { class: "field" }, [el("label", { text: pickText("Max Parallel", "最大并行数") }), pSel]),
        el("div", { class: "field full" }, [el("label", { text: pickText("Local Budget Account (if using online models)", "本地预算账户名（仅在线模型需要）") }), el("input", { class: "input mono", value: draft.http_account, onInput: (e) => (draft.http_account = e.target.value) })]),
      ]));
      draft.roles.forEach((role, idx) => {
        const bSel = el("select", { class: "select", onChange: (e) => { role.backend = e.target.value; if (role.backend === "acp" && !role.agent_pick) role.agent_pick = readyAgents[0]?.id || ""; if (role.backend === "http" && !role.model) { role.model = "gpt-4.1-mini"; role.url_env = "OPENAI_BASE_URL"; role.key_env = "OPENAI_API_KEY"; } redraw(); } }, [
          el("option", { value: "acp", text: pickText("Local Agent", "本机直连助手"), selected: role.backend === "acp" ? "selected" : null }),
          el("option", { value: "http", text: pickText("Online Model (Env Vars)", "在线模型（环境变量）"), selected: role.backend === "http" ? "selected" : null }),
        ]);
        let extra;
        if (role.backend === "acp") {
          const allLocal = [...readyAgents.map((a) => ({ id: a.id, label: a.label })), ...managedAgents.filter((m) => !readyAgents.some((a) => a.id === m.id)).map((m) => ({ id: m.id, label: m.id }))];
          const aSel = el("select", { class: "select", onChange: (e) => (role.agent_pick = e.target.value) });
          for (const a of allLocal) aSel.appendChild(el("option", { value: a.id, text: a.label, selected: role.agent_pick === a.id ? "selected" : null }));
          extra = el("div", { class: "field full" }, [el("label", { text: pickText("Local Agent", "选择本机助手") }), aSel]);
        } else {
          extra = el("div", { class: "field-grid", style: { gridColumn: "1 / -1" } }, [
            el("div", { class: "field full" }, [el("label", { text: pickText("Model ID", "模型 ID") }), el("input", { class: "input mono", value: role.model || "", onInput: (e) => (role.model = e.target.value) })]),
            el("div", { class: "field" }, [el("label", { text: pickText("URL Env Var", "地址环境变量名") }), el("input", { class: "input mono", value: role.url_env || "", onInput: (e) => (role.url_env = e.target.value) })]),
            el("div", { class: "field" }, [el("label", { text: pickText("Key Env Var", "密钥环境变量名") }), el("input", { class: "input mono", value: role.key_env || "", onInput: (e) => (role.key_env = e.target.value) })]),
          ]);
        }
        box.appendChild(el("div", { class: "inline-card", style: { gap: "8px" } }, [
          el("div", { style: { display: "flex", justifyContent: "space-between", alignItems: "center" } }, [
            el("strong", { text: `${pickText("Role", "角色")} #${idx + 1}` }),
            draft.roles.length > 1 ? el("button", { type: "button", class: "btn btn-sm btn-destructive", text: tr().delete, onClick: () => { draft.roles.splice(idx, 1); redraw(); } }) : null,
          ]),
          el("div", { class: "field-grid" }, [
            el("div", { class: "field" }, [el("label", { text: pickText("Role ID", "角色代号") }), el("input", { class: "input mono", value: role.id, onInput: (e) => (role.id = e.target.value) })]),
            el("div", { class: "field" }, [el("label", { text: pickText("Backend", "方式") }), bSel]),
            extra,
            el("div", { class: "field full" }, [
              el("label", { text: pickText("Instructions", "职责说明") }),
              el("textarea", { class: "textarea", value: role.role, onInput: (e) => (role.role = e.target.value) }),
              skills.length ? el("div", { class: "btn-row" }, skills.map((sk) => el("button", { type: "button", class: "btn btn-sm btn-plain", text: `+ ${pickText(sk.name, sk.name_zh)}`, onClick: () => { role.role = role.role ? `${role.role}\n${sk.payload.prompt}` : sk.payload.prompt; redraw(); } }))) : null,
            ]),
          ]),
        ]));
      });
      box.appendChild(el("button", { type: "button", class: "btn btn-sm", text: pickText("+ Add Role", "+ 添加角色"), onClick: () => { const f = readyAgents[0]; draft.roles.push(f ? { id: `role-${draft.roles.length + 1}`, backend: "acp", role: "Review changes.", agent_pick: f.id, timeout_ms: 120000 } : { id: `role-${draft.roles.length + 1}`, backend: "http", role: "Review changes.", model: "gpt-4.1-mini", url_env: "OPENAI_BASE_URL", key_env: "OPENAI_API_KEY", window: 128000, context_k: 16, output: 1024, input_limit: 64000, timeout_ms: 90000 }); redraw(); } }));
    }
    redraw();
    openModal(
      existing ? pickText(`Edit "${existing.name}"`, `编辑团队「${existing.name}」`) : pickText("New Team", "新建团队"),
      box,
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().save,
          cls: "btn-prominent",
          onClick: async () => {
            try {
              const agentsObj = {};
              const managedPayload = {};
              const used = new Set();
              let hasAcp = false;
              let hasHttp = false;
              for (const r of draft.roles) {
                const rid = r.id.trim();
                if (!rid) throw new Error(pickText("Role ID required.", "请填写角色代号。"));
                if (r.backend === "acp") {
                  hasAcp = true;
                  const baseId = r.agent_pick;
                  let regId = used.has(baseId) ? `${baseId}-${rid}` : baseId;
                  used.add(regId);
                  const found = readyAgents.find((a) => a.id === baseId);
                  if (found) managedPayload[regId] = { binary: found.binary, args: found.args, inherit_env: ["HOME", "PATH", "LANG", "LC_ALL", "LC_CTYPE", "TERM", "TMPDIR"], timeout_ms: Number(r.timeout_ms || 120000) };
                  agentsObj[rid] = { backend: "acp", role: r.role.trim(), registry_id: regId, timeout_ms: Number(r.timeout_ms || 120000) };
                } else {
                  hasHttp = true;
                  const win = Math.max(4096, Number(r.window || 128000));
                  const outCap = Math.max(128, Math.min(win / 4, Number(r.output || 1024)));
                  const inLim = Math.max(1024, Math.min(win - outCap, Number(r.input_limit || Math.floor(win / 2))));
                  agentsObj[rid] = { backend: "http", role: r.role.trim(), profile: { model: r.model.trim(), tokenizer: "estimate", window: win, input_limit: inLim, output: outCap, reserve: 256, context_k: Number(r.context_k || 16) }, timeout_ms: Number(r.timeout_ms || 90000), url_env: r.url_env.trim(), key_env: r.key_env.trim() };
                }
              }
              const preservedPrimary = existing?.config?.primary_agent && agentsObj[existing.config.primary_agent] ? existing.config.primary_agent : draft.roles[0]?.id?.trim() || null;
              const preservedReg = hasAcp ? (Object.keys(managedPayload).length > 0 ? b.agents.managed_registry_path : existing?.config?.acp_registry || b.agents.managed_registry_path) : null;
              await apiPost("/api/profiles/save", {
                name: draft.name.trim(),
                config: { agents: agentsObj, max_parallel: Math.max(1, hasHttp ? Math.min(2, draft.max_parallel) : draft.max_parallel), primary_agent: preservedPrimary, http_account: draft.http_account.trim() || null, acp_registry: preservedReg },
                managed_agents: managedPayload,
              });
              toast(pickText("Team saved.", "团队已保存。"));
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  function openCreateBudgetModal() {
    const nameIn = el("input", { class: "input mono", value: "default-budget" });
    const capIn = el("input", { class: "input", value: "5.00" });
    const modelIn = el("input", { class: "input mono", value: "gpt-4.1-mini" });
    const inR = el("input", { class: "input", value: "0.40" });
    const outR = el("input", { class: "input", value: "1.60" });
    const cacheR = el("input", { class: "input", value: "0.10" });
    openModal(
      pickText("New Local USD Budget", "新建本地美元预算"),
      el("div", { class: "field-grid" }, [
        el("div", { class: "field" }, [el("label", { text: pickText("Account Name", "账户名") }), nameIn]),
        el("div", { class: "field" }, [el("label", { text: pickText("Total Cap (USD)", "总上限（美元）") }), capIn]),
        el("div", { class: "field full" }, [el("label", { text: pickText("Model ID", "模型 ID") }), modelIn]),
        el("div", { class: "field" }, [el("label", { text: pickText("Input $/1M", "输入单价") }), inR]),
        el("div", { class: "field" }, [el("label", { text: pickText("Output $/1M", "输出单价") }), outR]),
        el("div", { class: "field full" }, [el("label", { text: pickText("Cached $/1M", "缓存单价") }), cacheR]),
      ]),
      [
        { label: tr().cancel, cls: "btn-plain" },
        {
          label: tr().save,
          cls: "btn-prominent",
          onClick: async () => {
            try {
              await apiPost("/api/budgets/create", { name: nameIn.value.trim(), project_usd: capIn.value.trim(), rates: [{ model: modelIn.value.trim(), input_per_m: inR.value.trim(), output_per_m: outR.value.trim(), cached_per_m: cacheR.value.trim() }] });
              toast(pickText("Budget created.", "本地预算已创建。"));
              await refreshBootstrap(true);
            } catch (e) {
              toast(e.message, "err");
              return false;
            }
          },
        },
      ]
    );
  }

  async function openHandoffApproveModal(runName, sourceTask, destTask) {
    try {
      const info = await apiPost("/api/runs/inspect", { run_name: runName, source_task: sourceTask });
      const receiptId = info.receipt_id || info.id || "";
      const agree = el("input", { type: "checkbox" });
      openModal(
        pickText(`Approve Handoff ${sourceTask} → ${destTask}`, `确认放行交接：${sourceTask} → ${destTask}`),
        el("div", { class: "stack" }, [
          el("pre", { class: "log-box", text: JSON.stringify(info, null, 2) }),
          el("label", { class: "check-row" }, [agree, el("span", { text: pickText("I reviewed this handoff and approve passing it forward.", "我已确认交接内容，同意传递给下一步。") })]),
        ]),
        [
          { label: tr().cancel, cls: "btn-plain" },
          {
            label: pickText("Approve", "确认放行"),
            cls: "btn-prominent",
            onClick: async () => {
              if (!agree.checked) return false;
              await apiPost("/api/runs/approve", { run_name: runName, source_task: sourceTask, dest_task: destTask, receipt_id: receiptId, confirmed: true });
              toast(pickText("Handoff approved.", "已放行交接。"));
              await refreshBootstrap(true);
            },
          },
        ]
      );
    } catch (e) {
      toast(e.message, "err");
    }
  }

  function downloadJson(filename, obj) {
    const blob = new Blob([JSON.stringify(obj, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = el("a", { href: url, download: filename });
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  }

  // Global macOS keyboard shortcuts: Cmd/Ctrl+B toggles sidebar, Esc closes popover/modal/sheet
  document.addEventListener("keydown", (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "b") {
      e.preventDefault();
      state.sidebarCollapsed = !state.sidebarCollapsed;
      document.getElementById("app-shell").classList.toggle("sidebar-collapsed", state.sidebarCollapsed);
    } else if (e.key === "Escape") {
      const pop = document.getElementById("popover-layer");
      const modal = document.getElementById("modal-root");
      if (pop && pop.dataset.open === "true") {
        closeTargetPopover();
      } else if (modal && modal.dataset.open === "true") {
        closeModal();
      } else if (state.sheetOpen) {
        closeSheet();
      }
    }
  });

  refreshBootstrap();
})();
