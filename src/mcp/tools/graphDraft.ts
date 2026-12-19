import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomInt, randomUUID } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import type { CreateGraphInput, GraphNode } from '../../core/types/graph.js';

type DraftStatus = 'building' | 'committing' | 'committed';

interface GraphDraft extends Omit<CreateGraphInput, 'nodes'> {
    nodes: GraphNode[];
    status: DraftStatus;
    graphId?: string;
    updatedAt: number;
}

export interface GraphDraftSummary {
    draftId: string;
    name: string;
    status: DraftStatus;
    nodeCount: number;
    nodeIds: string[];
    graphId?: string;
    updatedAt: number;
    expiresAt: number;
}

const DRAFT_TTL_MS = 30 * 60 * 1000;
const MAX_DRAFTS = 20;
const MAX_DRAFT_NODES = 500;
const MAX_APPEND_BYTES = 128 * 1024;
const MAX_DRAFT_BYTES = 2 * 1024 * 1024;
/** 记住多少个已删除的草稿 ID（防止合并写入时被其他进程的旧数据复活）；按时间与数量双重上限 */
const MAX_REMOVED_IDS = 500;
const DRAFT_FILE_NAME = 'graph-drafts.json';

/**
 * 草稿所在的用户状态目录：OH_MY_SAGE_STATE_DIR > Windows 的 %LOCALAPPDATA%\oh-my-sage >
 * $XDG_STATE_HOME/oh-my-sage > ~/.local/state/oh-my-sage。
 * 不再用系统临时目录：那里是多用户共享的，文件可能被别人读到或预先占用。
 * 旧版本留在临时目录的 oh-my-sage-graph-drafts.json 不导入（草稿 30 分钟就过期，导入共享目录里的文件也不安全）。
 */
export function defaultDraftStateDir(env: Record<string, string | undefined> = process.env, platform: NodeJS.Platform = process.platform): string {
    if (env.OH_MY_SAGE_STATE_DIR) return path.resolve(env.OH_MY_SAGE_STATE_DIR);
    if (platform === 'win32') return path.join(env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local'), 'oh-my-sage');
    if (env.XDG_STATE_HOME && path.isAbsolute(env.XDG_STATE_HOME)) return path.join(env.XDG_STATE_HOME, 'oh-my-sage');
    return path.join(os.homedir(), '.local', 'state', 'oh-my-sage');
}

export function defaultDraftStorePath(): string {
    return path.join(defaultDraftStateDir(), DRAFT_FILE_NAME);
}

function isDraft(value: unknown): value is GraphDraft {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
    const draft = value as Partial<GraphDraft>;
    return typeof draft.name === 'string' && Number.isFinite(draft.updatedAt)
        && (draft.status === 'building' || ((draft.status === 'committing' || draft.status === 'committed') && typeof draft.graphId === 'string' && !!draft.graphId))
        && Array.isArray(draft.nodes) && draft.nodes.every((node) => typeof node?.id === 'string' && typeof node.type === 'string');
}

function clone<T>(value: T): T {
    return structuredClone(value);
}

export class GraphDraftStore {
    private readonly drafts = new Map<string, GraphDraft>();
    private readonly activeCommits = new Map<string, string>();
    /** 已删除的草稿 ID → 删除时间 */
    private readonly removed = new Map<string, number>();
    private readonly cleanupTimer: NodeJS.Timeout;

    constructor(private readonly storePath = defaultDraftStorePath()) {
        this.load();
        this.cleanupTimer = setInterval(() => {
            try { this.prune(); } catch (error) { console.error('[GraphDraft] Cleanup failed', error); }
        }, 60_000);
        this.cleanupTimer.unref();
    }

    close(): void {
        clearInterval(this.cleanupTimer);
    }

    begin(input: Omit<CreateGraphInput, 'nodes'>): string {
        this.prune();
        if (this.drafts.size >= MAX_DRAFTS) throw new Error(`最多保留 ${MAX_DRAFTS} 个规则草稿`);
        const id = randomUUID();
        this.save(id, { ...clone(input), nodes: [], status: 'building', updatedAt: Date.now() });
        return id;
    }

    append(id: string, nodes: GraphNode[]): { nodeCount: number; appended: number } {
        this.refresh(id, true);
        const draft = this.requireBuilding(id);
        if (Buffer.byteLength(JSON.stringify(nodes)) > MAX_APPEND_BYTES) throw new Error('单批节点数据不能超过 128 KiB');
        const existing = new Map(draft.nodes.map((node) => [node.id, node]));
        const candidate = [...draft.nodes];
        let appended = 0;
        for (const node of nodes) {
            const previous = existing.get(node.id);
            if (previous) {
                if (isDeepStrictEqual(previous, node)) continue;
                throw new Error(`节点 ID ${node.id} 已存在且内容不同，请使用草稿编辑工具`);
            }
            const copy = clone(node);
            candidate.push(copy);
            existing.set(copy.id, copy);
            appended++;
        }
        if (candidate.length > MAX_DRAFT_NODES) throw new Error(`草稿最多允许 ${MAX_DRAFT_NODES} 个节点`);
        if (Buffer.byteLength(JSON.stringify(candidate)) > MAX_DRAFT_BYTES) throw new Error('规则草稿不能超过 2 MiB');
        this.save(id, { ...draft, nodes: candidate });
        return { nodeCount: candidate.length, appended };
    }

    edit(id: string, upsert: GraphNode[] = [], removeIds: string[] = []): GraphDraftSummary {
        this.refresh(id, true);
        const draft = this.requireBuilding(id);
        const remove = new Set(removeIds);
        const upserts = new Map(upsert.map((node) => [node.id, clone(node)]));
        if (upserts.size !== upsert.length) throw new Error('同一次编辑不能重复指定节点 ID');
        const knownIds = new Set(draft.nodes.map((node) => node.id));
        const candidate = draft.nodes
            .filter((node) => !remove.has(node.id))
            .map((node) => upserts.get(node.id) || node);
        for (const [nodeId, node] of upserts) {
            if (!knownIds.has(nodeId) || remove.has(nodeId)) candidate.push(node);
        }
        if (candidate.length > MAX_DRAFT_NODES) throw new Error(`草稿最多允许 ${MAX_DRAFT_NODES} 个节点`);
        if (Buffer.byteLength(JSON.stringify(candidate)) > MAX_DRAFT_BYTES) throw new Error('规则草稿不能超过 2 MiB');
        return this.summary(id, this.save(id, { ...draft, nodes: candidate }));
    }

    status(id: string): GraphDraftSummary {
        this.refresh(id);
        const draft = this.get(id);
        return this.summary(id, draft);
    }

    beginCommit(id: string): { input?: CreateGraphInput; committedGraphId?: string; commitToken?: string } {
        // 另一个进程可能已保留规则 ID：必须读到它，只能回读核对，不能再分配新 ID
        this.refresh(id, true);
        let draft = this.get(id);
        if (draft.status === 'committed') return { committedGraphId: draft.graphId };
        if (this.activeCommits.has(id)) throw new Error('规则草稿正在提交，请稍后查询状态');
        if (draft.nodes.length === 0) throw new Error('规则草稿没有节点');
        // Older reservations had no confirmOnly flag. Their outcome is just
        // as uncertain after a process exit as a newer reservation's.
        const confirmOnly = draft.status === 'committing';
        if (draft.status === 'building') {
            // A crash before the reply cannot make the next process submit again.
            draft = this.save(id, { ...draft, status: 'committing', confirmOnly: true, graphId: String(randomInt(1_000_000_000_000, 10_000_000_000_000)) });
        }
        const commitToken = randomUUID();
        this.activeCommits.set(id, commitToken);
        return {
            commitToken,
            input: {
                graphId: draft.graphId,
                ...(confirmOnly ? { confirmOnly: true } : {}),
                name: draft.name,
                nodes: clone(draft.nodes),
                variables: clone(draft.variables),
                enable: draft.enable,
            },
        };
    }

    /**
     * 标记提交完成。提交期间草稿被丢弃或过期时返回 null，不抛错：网关上的规则已经建好，调用方照常返回 graphId。
     */
    completeCommit(id: string, graphId: string, commitToken?: string): GraphDraftSummary | null {
        this.releaseCommit(id, commitToken);
        this.refresh(id);
        this.prune();
        const draft = this.drafts.get(id);
        if (!draft) return null;
        return this.summary(id, this.save(id, { ...draft, status: 'committed', graphId }));
    }

    failCommit(id: string, commitToken?: string): void {
        this.releaseCommit(id, commitToken);
        this.refresh(id);
        const draft = this.drafts.get(id);
        if (!draft || draft.status === 'committed') return;
        const { graphId: _id, confirmOnly: _held, ...editable } = draft;
        this.save(id, { ...editable, status: 'building' });
    }

    /** Keep the durable reservation even when the first response was lost. */
    holdCommit(id: string, commitToken?: string): void {
        this.releaseCommit(id, commitToken);
        this.refresh(id);
        const draft = this.drafts.get(id);
        if (!draft || draft.status !== 'committing' || draft.confirmOnly) return;
        this.save(id, { ...draft, confirmOnly: true });
    }

    private releaseCommit(id: string, commitToken?: string): void {
        const activeToken = this.activeCommits.get(id);
        if (!activeToken) return;
        if (!commitToken || activeToken !== commitToken) throw new Error('提交令牌不匹配，不能修改草稿状态');
        this.activeCommits.delete(id);
    }

    delete(id: string): boolean {
        this.refresh(id, true);
        const previous = this.drafts.get(id);
        this.drafts.delete(id);
        this.markRemoved(id);
        if (!previous) return false;
        try {
            this.persist(id);
            return true;
        } catch (error) {
            this.removed.delete(id);
            this.drafts.set(id, previous);
            throw error;
        }
    }

    private markRemoved(id: string): void {
        this.removed.delete(id);
        this.removed.set(id, Date.now());
        while (this.removed.size > MAX_REMOVED_IDS) this.removed.delete(this.removed.keys().next().value!);
    }

    /**
     * 其他进程可能已推进、保留或丢弃这个草稿：每次操作前按文件校正内存副本。
     * 文件更新、状态不同或条目已不在时以文件为准；读不出文件时写操作报错，只读查询沿用内存副本。
     */
    private refresh(id: string, forWrite = false): void {
        const stored = this.readStore(forWrite);
        if (!stored || this.removed.has(id)) return;
        const memory = this.drafts.get(id);
        const file = Object.hasOwn(stored, id) && stored[id].updatedAt >= Date.now() - DRAFT_TTL_MS ? stored[id] : undefined;
        if (!file) {
            this.drafts.delete(id);
            return;
        }
        // 本进程已确认、但没能写进文件的提交回执：文件里仍是同一规则 ID 的提交中记录
        if (memory?.status === 'committed' && file.status === 'committing' && file.graphId === memory.graphId) return;
        if (!memory || file.updatedAt > memory.updatedAt || file.status !== memory.status
            || (file.updatedAt === memory.updatedAt && !isDeepStrictEqual(file, memory))) {
            this.drafts.set(id, file);
        }
    }

    private requireBuilding(id: string): GraphDraft {
        const draft = this.get(id);
        if (draft.status !== 'building') throw new Error(`规则草稿当前状态为 ${draft.status}，不能修改`);
        return draft;
    }

    private get(id: string): GraphDraft {
        this.prune();
        const draft = this.drafts.get(id);
        if (!draft) throw new Error('规则草稿不存在或已过期');
        return draft;
    }

    private summary(id: string, draft: GraphDraft): GraphDraftSummary {
        return {
            draftId: id,
            name: draft.name,
            status: draft.status,
            nodeCount: draft.nodes.length,
            nodeIds: draft.nodes.map((node) => node.id),
            graphId: draft.graphId,
            updatedAt: draft.updatedAt,
            expiresAt: draft.updatedAt + DRAFT_TTL_MS,
        };
    }

    private save(id: string, draft: GraphDraft): GraphDraft {
        const previous = this.drafts.get(id);
        // 进程之间按 updatedAt 判断新旧，同一毫秒内的连续修改也必须严格递增
        draft.updatedAt = Math.max(Date.now(), (previous?.updatedAt ?? 0) + 1);
        this.drafts.set(id, draft);
        try {
            this.persist(id);
            return draft;
        } catch (error) {
            // The hub may already own the rule. Preserve a confirmed receipt in memory.
            if (draft.status !== 'committed') {
                if (previous) this.drafts.set(id, previous);
                else this.drafts.delete(id);
            }
            throw error;
        }
    }

    private prune(): void {
        const cutoff = Date.now() - DRAFT_TTL_MS;
        let changed = false;
        for (const [id, draft] of this.drafts) {
            if (draft.updatedAt < cutoff) {
                // 只丢掉过期的内存副本：其他进程可能已续期文件里的同一草稿，文件中的过期条目在写入时按时间过滤
                this.drafts.delete(id);
                changed = true;
            }
        }
        // 删除超过 TTL 的记录可以忘掉：文件里同 ID 的草稿最晚在删除时更新过，此时也已过期，合并时会被过滤
        for (const [id, removedAt] of this.removed) {
            if (removedAt < cutoff) this.removed.delete(id);
        }
        if (changed) this.persist();
    }

    /** 文件不存在视为空库；读不出来时写操作报错，只读调用返回 undefined */
    private readStore(forWrite = false): Record<string, GraphDraft> | undefined {
        let parsed: unknown;
        try {
            parsed = JSON.parse(fs.readFileSync(this.storePath, 'utf8'));
        } catch (error) {
            if ((error as NodeJS.ErrnoException).code === 'ENOENT') return {};
            if (forWrite) throw new Error('读取草稿文件失败，未覆盖已有草稿');
            console.error('[GraphDraft] 读取草稿失败');
            return undefined;
        }
        if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
        // 跳过格式不对的条目（文件被手改或损坏时不影响其他草稿）
        return Object.fromEntries(Object.entries(parsed as Record<string, unknown>).filter((entry): entry is [string, GraphDraft] => isDraft(entry[1])));
    }

    private load(): void {
        const cutoff = Date.now() - DRAFT_TTL_MS;
        for (const [id, draft] of Object.entries(this.readStore() ?? {})) {
            if (draft.updatedAt >= cutoff) this.drafts.set(id, draft);
        }
    }

    /** 只写入本次改动的草稿（changed），其余草稿一律以文件为准，避免用旧的内存副本覆盖其他进程的修改 */
    private persist(changed?: string): void {
        const directory = path.dirname(this.storePath);
        // 新建的目录只允许本用户访问（已存在的目录不改权限）；Windows 上 mode 无效，%LOCALAPPDATA% 本身就是用户私有
        fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
        // ponytail: no file lock; concurrent edits of the same draft between refresh and rename still resolve last-write-wins
        const cutoff = Date.now() - DRAFT_TTL_MS;
        const merged: Record<string, GraphDraft> = {};
        for (const [id, draft] of Object.entries(this.readStore(true) ?? {})) {
            if (id === changed || this.removed.has(id) || draft.updatedAt < cutoff) continue;
            merged[id] = draft;
        }
        const draft = changed === undefined ? undefined : this.drafts.get(changed);
        if (changed !== undefined && draft) merged[changed] = draft;
        // 随机文件名 + wx：不跟随、不覆盖别人预先放好的文件或符号链接
        const temporary = `${this.storePath}.${randomUUID()}.tmp`;
        fs.writeFileSync(temporary, JSON.stringify(merged), { flag: 'wx', mode: 0o600 });
        try {
            fs.renameSync(temporary, this.storePath);
        } catch (error) {
            fs.rmSync(temporary, { force: true });
            throw error;
        }
    }
}
