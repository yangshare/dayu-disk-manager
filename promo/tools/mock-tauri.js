// Mock of the Tauri runtime for rendering the real Vue UI in Chromium (promo screenshots).
// Loaded via Playwright add_init_script before the app boots.
(() => {
  const GB = 1024 ** 3;
  const MB = 1024 ** 2;
  const delay = (ms) => new Promise((r) => setTimeout(r, ms));

  const node = (o) => Object.assign({
    linkedTargetSizeBytes: null, fileCount: 0, dirCount: 0, depth: 0,
    isReparse: false, reparseTag: null, isJunction: false, accessState: 'accessible',
    matchedPreset: null, category: null, autoMigrate: false, scanStatus: null,
    migrationId: null, childCount: 0, filteredChildCount: 0,
  }, o);

  // ---------- preset-matched / recommended nodes ----------
  const wechat = node({
    path: 'C:\\Users\\Alex\\Documents\\WeChat Files', displayName: 'WeChat Files',
    sizeBytes: Math.round(32.4 * GB), depth: 3, fileCount: 48213, dirCount: 312,
    matchedPreset: 'wechat', category: 'communication', autoMigrate: true,
  });
  const steamapps = node({
    path: 'C:\\Program Files (x86)\\Steam\\steamapps', displayName: 'steamapps',
    sizeBytes: Math.round(24.6 * GB), depth: 3, fileCount: 1264, dirCount: 38,
    matchedPreset: 'steam', category: 'game_library', autoMigrate: false,
  });
  const jetbrains = node({
    path: 'C:\\Users\\Alex\\AppData\\Roaming\\JetBrains', displayName: 'JetBrains',
    sizeBytes: Math.round(3.8 * GB), depth: 3, fileCount: 9184, dirCount: 164,
    matchedPreset: 'jetbrains', category: 'ide', autoMigrate: true,
  });
  const npmCache = node({
    path: 'C:\\Users\\Alex\\AppData\\Local\\npm-cache', displayName: 'npm-cache',
    sizeBytes: Math.round(2.1 * GB), depth: 3, fileCount: 21538, dirCount: 902,
    matchedPreset: 'npm-cache', category: 'dev_cache', autoMigrate: true,
  });

  // ---------- tree ----------
  const nodeByPath = {};
  const childrenByPath = {};
  const register = (n, children = []) => {
    nodeByPath[n.path] = n;
    if (children.length) childrenByPath[n.path] = children;
  };

  const alex = node({ path: 'C:\\Users\\Alex', displayName: 'Alex', sizeBytes: Math.round(88.6 * GB), depth: 1, fileCount: 96124, dirCount: 2941, childCount: 3, filteredChildCount: 2 });
  const appData = node({ path: 'C:\\Users\\Alex\\AppData', displayName: 'AppData', sizeBytes: Math.round(52.8 * GB), depth: 2, fileCount: 64122, dirCount: 1820, childCount: 2, filteredChildCount: 3 });
  const documents = node({ path: 'C:\\Users\\Alex\\Documents', displayName: 'Documents', sizeBytes: Math.round(32.4 * GB), depth: 2, fileCount: 48213, dirCount: 312, childCount: 1, filteredChildCount: 1 });
  const cargo = node({ path: 'C:\\Users\\Alex\\.cargo', displayName: '.cargo', sizeBytes: Math.round(1.9 * GB), depth: 2, fileCount: 2140, dirCount: 86, childCount: 0 });
  const local = node({ path: 'C:\\Users\\Alex\\AppData\\Local', displayName: 'Local', sizeBytes: Math.round(35.6 * GB), depth: 3, fileCount: 41208, dirCount: 1210, childCount: 2, filteredChildCount: 6 });
  const roaming = node({ path: 'C:\\Users\\Alex\\AppData\\Roaming', displayName: 'Roaming', sizeBytes: Math.round(17.2 * GB), depth: 3, fileCount: 22914, dirCount: 610, childCount: 1, filteredChildCount: 2 });
  const users = node({ path: 'C:\\Users', displayName: 'Users', sizeBytes: Math.round(96.4 * GB), depth: 0, fileCount: 98124, dirCount: 2971, childCount: 1, filteredChildCount: 3 });

  const steam = node({ path: 'C:\\Program Files (x86)\\Steam', displayName: 'Steam', sizeBytes: Math.round(24.6 * GB), depth: 1, fileCount: 1264, dirCount: 38, childCount: 1 });
  const pf86 = node({ path: 'C:\\Program Files (x86)', displayName: 'Program Files (x86)', sizeBytes: Math.round(38.6 * GB), depth: 0, fileCount: 14302, dirCount: 412, childCount: 1, filteredChildCount: 2 });
  const pf = node({ path: 'C:\\Program Files', displayName: 'Program Files', sizeBytes: Math.round(38.2 * GB), depth: 0, fileCount: 18244, dirCount: 516, childCount: 0, filteredChildCount: 5 });
  const programData = node({ path: 'C:\\ProgramData', displayName: 'ProgramData', sizeBytes: Math.round(12.7 * GB), depth: 0, fileCount: 9120, dirCount: 233, childCount: 0, filteredChildCount: 4 });
  const winOld = node({ path: 'C:\\Windows.old', displayName: 'Windows.old', sizeBytes: Math.round(9.8 * GB), depth: 0, fileCount: 41208, dirCount: 1910, childCount: 0 });
  const conda = node({ path: 'C:\\Miniconda3', displayName: 'Miniconda3', sizeBytes: Math.round(6.4 * GB), depth: 0, fileCount: 30112, dirCount: 2140, childCount: 0 });
  const vcpkg = node({ path: 'C:\\vcpkg', displayName: 'vcpkg', sizeBytes: Math.round(4.1 * GB), depth: 0, fileCount: 12048, dirCount: 642, childCount: 0 });

  register(users, [alex]);
  register(alex, [appData, documents, cargo]);
  register(appData, [local, roaming]);
  register(documents, [wechat]);
  register(local, [npmCache]);
  register(roaming, [jetbrains]);
  register(pf86, [steam]);
  register(steam, [steamapps]);
  [programData, winOld, conda, vcpkg, pf].forEach((n) => register(n));

  const rootNodes = [users, pf86, pf, programData, winOld, conda, vcpkg];
  const recommended = [wechat, steamapps, jetbrains, npmCache];

  const snapshot = {
    scanId: 'promo-scan-01',
    source: 'mft',
    roots: rootNodes,
    filteredRootCount: 2,
    rootFileSummary: {
      directFileSizeBytes: Math.round(1.8 * GB),
      directFileCount: 12,
      systemMetadataSizeBytes: Math.round(0.4 * GB),
      totalKnownSizeBytes: Math.round(258.9 * GB),
      incomplete: false,
    },
    diagnostics: {
      scannedRecords: 1284126, scannedDirs: 98642, scannedFiles: 1185484,
      skippedRecords: 37, orphanEntries: 0, hardLinkEntries: 2114,
      unresolvedExtensions: 0,
    },
  };

  const config = {
    schemaVersion: 1,
    repository: 'D:/Migrated',
    scan: { minSizeMb: 500, excludePaths: ['C:/Windows', 'C:/Program Files/WindowsApps'] },
    presets: [],
  };

  const wechatTarget = 'D:\\Migrated\\wechat\\8f3c2a1e-4b7d-4e6a-9c21-7d5e0f3a9b10\\data';
  const links = [
    { id: '8f3c2a1e-4b7d-4e6a-9c21-7d5e0f3a9b10', source: 'C:\\Users\\Alex\\Documents\\WeChat Files', target: wechatTarget, preset: 'wechat', createdAt: '2026-12-22 10:42', status: 'active', valid: true, broken: false },
    { id: '3a91d5c7-2e64-4b18-a9f0-51c8b6e2d704', source: 'C:\\Users\\Alex\\AppData\\Local\\npm-cache', target: 'D:\\Migrated\\npm-cache\\3a91d5c7-2e64-4b18-a9f0-51c8b6e2d704\\data', preset: 'npm-cache', createdAt: '2026-12-20 16:08', status: 'active', valid: true, broken: false },
    { id: 'b47e0f92-6c1a-4d3e-8a75-9e2f4c1d6b83', source: 'C:\\Program Files (x86)\\Steam\\steamapps', target: 'D:\\Migrated\\steam\\b47e0f92-6c1a-4d3e-8a75-9e2f4c1d6b83\\data', preset: 'steam', createdAt: '2026-12-18 21:15', status: 'active', valid: true, broken: false },
    { id: 'd2c6a418-9f03-47b2-bc6e-0a1d8f5e3c29', source: 'C:\\Users\\Alex\\AppData\\Roaming\\JetBrains', target: 'D:\\Migrated\\jetbrains\\d2c6a418-9f03-47b2-bc6e-0a1d8f5e3c29\\data', preset: 'jetbrains', createdAt: '2026-12-17 09:26', status: 'old_pending_delete', valid: true, broken: false },
  ];

  const history = [
    { op: 'migrate', id: links[0].id, src: links[0].source, dst: wechatTarget, result: 'ok', time: '2026-12-22 10:42:07', durationSec: 96 },
    { op: 'migrate', id: links[1].id, src: links[1].source, dst: links[1].target, result: 'ok', time: '2026-12-20 16:08:41', durationSec: 11 },
    { op: 'restore', id: 'c9f3a620-7d14-4e85-9b2a-6e0c4f1d8a57', src: 'C:\\Users\\Alex\\AppData\\Local\\Temp\\pip-build', dst: 'D:\\Migrated\\pip\\c9f3a620-7d14-4e85-9b2a-6e0c4f1d8a57\\data', result: 'ok', time: '2026-12-19 11:20:03', durationSec: 7 },
    { op: 'migrate', id: links[2].id, src: links[2].source, dst: links[2].target, result: 'ok', time: '2026-12-18 21:15:52', durationSec: 184 },
    { op: 'migrate', id: links[3].id, src: links[3].source, dst: links[3].target, result: 'ok', time: '2026-12-17 09:26:18', durationSec: 32 },
    { op: 'break_link', id: 'e5a1c739-0b28-4f61-8d3e-2b9c7f4a1e06', src: 'C:\\Users\\Alex\\AppData\\Local\\old-cache', dst: 'D:\\Migrated\\custom\\e5a1c739-0b28-4f61-8d3e-2b9c7f4a1e06\\data', result: 'ok', time: '2026-12-15 19:02:44', durationSec: 0 },
  ];

  const precheckReports = {
    [wechat.path]: { ok: true, warnings: [], blockers: [], sourceSizeBytes: wechat.sizeBytes, targetFreeBytes: Math.round(186.3 * GB), vssAvailable: true },
    [steamapps.path]: { ok: false, warnings: ['检测到 Steam 正在运行，请先关闭后再迁移'], blockers: [], sourceSizeBytes: steamapps.sizeBytes, targetFreeBytes: Math.round(186.3 * GB), vssAvailable: true },
  };

  // ---------- runtime plumbing ----------
  const callbacks = new Map();
  const listeners = new Map();
  let nextCallbackId = 1;
  let nextEventId = 1;

  function emitEvent(event, payload) {
    const reg = listeners.get(event);
    if (!reg) return;
    for (const [eventId, cbId] of reg) {
      const rec = callbacks.get(cbId);
      if (!rec) continue;
      try { rec.cb({ event, id: eventId, payload }); } catch (e) { console.error('[mock] listener failed', e); }
    }
  }

  let scanTimer = null;
  async function runScan() {
    const total = 1284126;
    const steps = 22;
    const phases = ['reading_mft', 'reading_mft', 'reading_mft', 'aggregating', 'aggregating', 'aggregating', 'annotating', 'annotating', 'walking_fs'];
    for (let i = 1; i <= steps; i++) {
      const frac = i / steps;
      emitEvent('dayu://scan-progress', {
        scannedRecords: Math.round(total * frac),
        scannedDirs: Math.round(98642 * frac),
        scannedFiles: Math.round(1185484 * frac),
        estimatedRecordSlots: total + 4096,
        currentPhase: phases[Math.min(phases.length - 1, Math.floor(frac * phases.length))],
      });
      await delay(140);
    }
    return { kind: 'complete', snapshot };
  }

  const STAGE_PLAN = [
    { stage: 'copying', from: 0, to: 60, message: '正在复制到迁移仓库', ms: 2600 },
    { stage: 'verifying', from: 60, to: 70, message: '校验 manifest', ms: 520 },
    { stage: 'renaming_source', from: 70, to: 80, message: '改名源目录', ms: 420 },
    { stage: 'syncing', from: 80, to: 86, message: '检查复制期间的变化', ms: 420 },
    { stage: 'creating_junction', from: 86, to: 92, message: '建立 junction', ms: 520 },
    { stage: 'recording', from: 92, to: 96, message: '记录迁移映射', ms: 360 },
    { stage: 'cleaning', from: 96, to: 100, message: '清理原目录', ms: 420 },
  ];
  const SAMPLE_FILES = [
    'FileStorage\\MsgAttach\\8f3c2a1e\\2026-12\\video_20261220_181245.mp4',
    'FileStorage\\MsgAttach\\8f3c2a1e\\2026-12\\report_final_v3.pdf',
    'FileStorage\\MsgFile\\2026-11\\设计稿归档.zip',
    'FileStorage\\Image\\2f\\2f91c7a4e3b1d0c8a6f4e2d1c0b9a877.thumb',
    'FileStorage\\Cache\\2026-12\\sns_cache_4d2a9f.dat',
  ];

  async function runMigration(taskId) {
    const totalBytes = wechat.sizeBytes;
    const totalFiles = 48213;
    const hold = window.__PROMO_HOLD_STAGE;
    if (hold) {
      const holdPercents = { copying: 38, verifying: 67, renaming_source: 73, syncing: 83, creating_junction: 90, recording: 95, cleaning: 99 };
      const plan = STAGE_PLAN.find((p) => p.stage === hold) || STAGE_PLAN[0];
      const percent = holdPercents[plan.stage] ?? plan.from;
      const transfer = plan.stage === 'copying' ? {
        phase: 'copying', completedBytes: Math.round(totalBytes * 0.63), totalBytes,
        completedFiles: 30133, totalFiles,
        currentPath: 'D:\\Migrated\\wechat\\8f3c2a1e-4b7d-4e6a-9c21-7d5e0f3a9b10\\data.tmp\\FileStorage\\Image\\2f\\2f91c7a4e3b1d0c8a6f4e2d1c0b9a877.thumb',
      } : undefined;
      emitEvent('dayu://progress', { taskId, stage: plan.stage, percent, message: plan.message, transfer });
      return new Promise(() => {});
    }
    for (const plan of STAGE_PLAN) {
      const steps = plan.stage === 'copying' ? 16 : 3;
      for (let i = 1; i <= steps; i++) {
        const frac = i / steps;
        const percent = Math.round(plan.from + (plan.to - plan.from) * frac);
        let transfer;
        if (plan.stage === 'copying') {
          const copyFrac = Math.max(frac, 0.03);
          transfer = {
            phase: 'copying',
            completedBytes: Math.round(totalBytes * copyFrac),
            totalBytes,
            completedFiles: Math.round(totalFiles * copyFrac),
            totalFiles,
            currentPath: 'D:\\Migrated\\wechat\\8f3c2a1e-4b7d-4e6a-9c21-7d5e0f3a9b10\\data.tmp\\' + SAMPLE_FILES[Math.floor(copyFrac * (SAMPLE_FILES.length - 0.01))],
          };
        }
        emitEvent('dayu://progress', {
          taskId,
          stage: plan.stage,
          percent,
          message: plan.message,
          transfer,
        });
        await delay(plan.ms / steps);
      }
    }
    return {
      id: '8f3c2a1e-4b7d-4e6a-9c21-7d5e0f3a9b10', schemaVersion: 1,
      source: wechat.path, target: wechatTarget,
      oldPath: wechat.path + '.dayu-old-task-8f3c2a1e',
      preset: 'wechat', createdAt: '2026-12-22T10:42:00+08:00', status: 'active',
      sourceVolumeSerial: '4A2F-91C3', targetVolumeSerial: '9B71-D402',
      recycleBinRef: '', pendingCleanup: null,
    };
  }

  function handle(cmd, args = {}) {
    switch (cmd) {
      case 'plugin:event|listen': {
        const eventId = nextEventId++;
        if (!listeners.has(args.event)) listeners.set(args.event, new Map());
        listeners.get(args.event).set(eventId, args.handler);
        return Promise.resolve(eventId);
      }
      case 'plugin:event|unlisten': {
        listeners.get(args.event)?.delete(args.eventId);
        return Promise.resolve(true);
      }
      case 'plugin:app|version':
        return Promise.resolve('0.1.0');
      case 'plugin:updater|check':
        return Promise.resolve(null);
      case 'take_startup_scan_intent':
        return Promise.resolve(false);
      case 'get_config':
        return Promise.resolve(JSON.parse(JSON.stringify(config)));
      case 'save_config':
        return Promise.resolve(null);
      case 'export_history':
        return Promise.resolve(history.map((h) => JSON.stringify(h)).join('\n'));
      case 'list_history': {
        const items = args.op ? history.filter((h) => h.op === args.op) : history;
        return Promise.resolve(JSON.parse(JSON.stringify(items)));
      }
      case 'list_links':
        return Promise.resolve(JSON.parse(JSON.stringify(links)));
      case 'break_link_cmd':
        return Promise.resolve(true);
      case 'precheck_migrate': {
        const report = precheckReports[args.src] || {
          ok: true, warnings: [], blockers: [],
          sourceSizeBytes: nodeByPath[args.src]?.sizeBytes ?? Math.round(2.1 * GB),
          targetFreeBytes: Math.round(186.3 * GB), vssAvailable: true,
        };
        return delay(650).then(() => JSON.parse(JSON.stringify(report)));
      }
      case 'scan_drive':
        return runScan();
      case 'cancel_scan':
        return Promise.resolve(true);
      case 'expand_node': {
        const kids = childrenByPath[args.path] || [];
        const start = args.offset || 0;
        const limit = args.limit || 200;
        const slice = kids.slice(start, start + limit);
        const nextOffset = start + limit < kids.length ? start + limit : null;
        return delay(180).then(() => ({ items: JSON.parse(JSON.stringify(slice)), total: kids.length, nextOffset }));
      }
      case 'reveal_node': {
        const target = args.path;
        const levels = [];
        let cur = target;
        while (true) {
          const parent = Object.values(nodeByPath).find((n) => (childrenByPath[n.path] || []).some((c) => c.path === cur));
          if (!parent) break;
          const kids = childrenByPath[parent.path] || [];
          levels.unshift({
            parentPath: parent.path,
            page: { items: JSON.parse(JSON.stringify(kids)), total: kids.length, nextOffset: null },
          });
          if (parent.depth === 0) break;
          cur = parent.path;
        }
        return delay(220).then(() => levels);
      }
      case 'list_recommended':
        return Promise.resolve(JSON.parse(JSON.stringify(recommended)));
      case 'start_migrate': {
        const taskId = `task-${args.migrationId}`;
        return runMigration(taskId);
      }
      case 'cancel_migrate':
        return Promise.resolve(true);
      case 'start_restore': {
        const taskId = `restore-${args.migrationId}`;
        return (async () => {
          const plan = [
            { stage: 'copying', from: 0, to: 50, message: '正在复制回原磁盘', ms: 1400 },
            { stage: 'verifying', from: 50, to: 70, message: '校验 manifest', ms: 500 },
            { stage: 'removing_junction', from: 70, to: 80, message: '删除 junction', ms: 400 },
            { stage: 'switching', from: 80, to: 90, message: '切换为普通目录', ms: 400 },
            { stage: 'cleaning', from: 90, to: 100, message: '清理目标数据', ms: 400 },
          ];
          for (const p of plan) {
            for (let i = 1; i <= 3; i++) {
              emitEvent('dayu://progress', { taskId, stage: p.stage, percent: Math.round(p.from + (p.to - p.from) * i / 3), message: p.message });
              await delay(p.ms / 3);
            }
          }
          return true;
        })();
      }
      case 'get_recovery_advice':
        return Promise.resolve([]);
      case 'restart_elevated':
        return Promise.resolve(false);
      default:
        if (cmd.startsWith('plugin:window|')) return Promise.resolve(null);
        if (cmd.startsWith('plugin:log|')) return Promise.resolve(null);
        if (cmd.startsWith('plugin:dialog|')) return Promise.resolve(true);
        if (cmd.startsWith('plugin:process|')) return Promise.resolve(true);
        console.warn('[mock] unhandled invoke', cmd, args);
        return Promise.resolve(null);
    }
  }

  window.isTauri = true;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener(event, eventId) { listeners.get(event)?.delete(eventId); },
  };
  window.__TAURI_INTERNALS__ = {
    metadata: {
      currentWindow: { label: 'main' },
      currentWebview: { label: 'main', windowLabel: 'main' },
    },
    transformCallback(cb, once) {
      const id = nextCallbackId++;
      callbacks.set(id, { cb, once });
      return id;
    },
    unregisterCallback(id) { callbacks.delete(id); },
    invoke: handle,
  };

  window.__promo = { emit: emitEvent, snapshot };
})();
