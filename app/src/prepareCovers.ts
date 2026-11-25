import type { Song, HistoryCover } from "./types";
const decodeImage = async (src: string) => {
  const image = new Image();
  image.src = src;
  await image.decode();
};

/** History keeps its placeholder until decoding succeeds, sharing repeated artwork within a page. */
export async function prepareHistoryCovers(covers: HistoryCover[], decode = decodeImage, onReady?: (cover: HistoryCover) => void): Promise<HistoryCover[]> {
  const requests = new Map<string, Promise<boolean>>();
  const prepared: HistoryCover[] = [];
  for (let start = 0; start < covers.length; start += 6) {
    const batch = await Promise.all(covers.slice(start, start + 6).map(async cover => {
      const src = cover.coverDataUri;
      if (!src) return cover;
      if (!requests.has(src)) requests.set(src, decode(src).then(() => true, () => false));
      if (!await requests.get(src)!) return { ...cover, coverDataUri: null };
      onReady?.(cover);
      return cover;
    }));
    prepared.push(...batch);
  }
  return prepared;
}
export async function prepareCovers(
  songs: Song[],
  fallback: string,
  decode = decodeImage,
): Promise<Song[]> {
  const requests = new Map<string, Promise<boolean>>();
  const prepare = (src: string) => {
    if (!requests.has(src))
      requests.set(
        src,
        decode(src).then(
          () => true,
          () => false,
        ),
      );
    return requests.get(src)!;
  };
  return Promise.all(
    songs.map(async (song) => {
      const src = song.coverDataUri || (song.mysteryMode ? fallback : "");
      if (!src || (await prepare(src))) return song;
      if (song.mysteryMode) await prepare(fallback);
      return {
        ...song,
        coverDataUri: null,
        coverError: "封面加载失败，请稍后重试",
      };
    }),
  );
}
