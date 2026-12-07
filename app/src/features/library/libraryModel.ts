import type { SourceSummary, SourceIdentity, LibraryPatch } from "../../types";

export type LibrarySort = "added" | "name" | "updated";

/** A playlist and an album with the same ID are different sources. */
export function sourceKey(entry: SourceIdentity): string {
  return JSON.stringify([entry.platform, entry.sourceKind, entry.sourceId]);
}
export function sourceIdentity({ platform, sourceKind, sourceId }: SourceIdentity): SourceIdentity {
  return { platform, sourceKind, sourceId };
}

export function libraryCoverRevisions(entries: SourceSummary[]): Record<string, string> {
  return Object.fromEntries(entries.filter(entry => entry.coverRevision && entry.coverDataUri)
    .map(entry => [`${entry.platform}/${entry.sourceKind}/${entry.sourceId}`, entry.coverRevision!]));
}

export function mergeLibraryCovers(previous: SourceSummary[], incoming: SourceSummary[]): SourceSummary[] {
  const covers = new Map(previous.map(entry => [sourceKey(entry), entry]));
  let changed = false;
  const merged = incoming.map(entry => {
    const old = covers.get(sourceKey(entry));
    if (!entry.coverDataUri && entry.coverRevision && entry.coverRevision === old?.coverRevision && old.coverDataUri) {
      changed = true;
      return { ...entry, coverDataUri: old.coverDataUri };
    }
    return entry;
  });
  return changed ? merged : incoming;
}

/** Source settings own order and labels; unchanged summaries keep their prepared covers. */
export function mergeLibraryEntries(previous: SourceSummary[], patch: LibraryPatch): SourceSummary[] | null {
  const entries = new Map(previous.map(entry => [sourceKey(entry), entry]));
  patch.updatedSources.forEach(entry => entries.set(sourceKey(entry), entry));
  const starredKeys = new Set(patch.settings.sourceStars?.map(sourceKey));
  const merged: SourceSummary[] = [];
  for (const source of patch.settings.sources) {
    const key = sourceKey(source);
    const entry = entries.get(key);
    if (!entry) return null;
    const title = source.title || source.sourceId;
    const starred = starredKeys.has(key);
    merged.push(entry.title === title && entry.remark === source.remark && entry.enabled === source.enabled && entry.updatedAt === source.updatedAt && !!entry.starred === starred
      ? entry : { ...entry, title, remark: source.remark, enabled: source.enabled, updatedAt: source.updatedAt, starred });
  }
  return merged;
}

export function filterLibrary(entries: SourceSummary[], query: string, platform: string, sort: LibrarySort, locale: string): SourceSummary[] {
  const text = query.trim().toLocaleLowerCase(locale);
  const visible = entries.filter((entry) => (!platform || entry.platform === platform) &&
    `${entry.title} ${entry.remark} ${entry.sourceId}`.toLocaleLowerCase(locale).includes(text));
  if (sort === "name") visible.sort((a, b) => a.title.localeCompare(b.title, locale));
  if (sort === "updated") visible.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  return visible.sort((a, b) => Number(!!b.starred) - Number(!!a.starred));
}
