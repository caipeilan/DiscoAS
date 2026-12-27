import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import ts from "typescript";
const source = ts.transpileModule(fs.readFileSync(new URL("../src/features/hand/handLayout.ts", import.meta.url), "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext },
}).outputText;
const { handCardSize, mergeHandCards, handLayout, canPlayDrag, reorderIndex, reorderCards, groupedHandLayout, reorderHandGroups, handIntakeIndex, hoverGroupedHandIndex } = await import(`data:text/javascript;base64,${Buffer.from(source).toString("base64")}`);
const dockSource = ts.transpileModule(fs.readFileSync(new URL("../src/features/hand/floatingDock.ts", import.meta.url), "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.ESNext },
}).outputText;
const { floatingDockRect, defaultDockPoint, settleDockPoint, dockPlaybackSide, dockPlaybackRect, dockPlaybackHeight, dockControlLayout, dockPlaylistRect, skillTipRect } = await import(`data:text/javascript;base64,${Buffer.from(dockSource).toString("base64")}`);
const settings = { side: "bottom", scale: 1, edgeOffsetPx: 12, positionPercent: 50, overlapPercent: 45, tiltDegrees: 12 };
const area = { left: 200, top: 100, width: 1280, height: 680 };
test("the playback row uses its monitor's vertical half and stays inside its work area", () => {
  const bounds = { left: -1280, top: -200, width: 1280, height: 900 };
  for (const x of [-1272, -8]) for (const y of [-178, 678]) for (const cover of [.5, 1, 2]) {
    const point = { x, y }, side = dockPlaybackSide(point, [bounds]);
    assert.equal(side, y < 250 ? "below" : "above");
    const row = dockPlaybackRect(point, 44, [bounds], x < -640 ? "right" : "left", side, cover);
    assert.ok(row.left >= bounds.left && row.left + row.width <= 0);
    assert.ok(row.top >= bounds.top && row.top + row.height <= 700);
    if (side === "below") assert.ok(row.top > y + 22);
    else assert.ok(row.top + row.height < y - 22);
  }
  assert.equal(dockPlaybackHeight(44), 66);
  assert.equal(dockPlaybackHeight(44, .5), 44);
  assert.equal(dockPlaybackHeight(44, 2), 110);
});
test("vertical edge settling aligns the visible toolbar with the top and taskbar edge", () => {
  for (const diameter of [44, 76]) {
    assert.equal(settleDockPoint({ x: 600, y: -999 }, diameter, [area]).y, area.top + diameter / 2);
    assert.equal(settleDockPoint({ x: 600, y: 9999 }, diameter, [area]).y, area.top + area.height - diameter / 2);
  }
});

test("content-sized docks preserve the Logo anchor on both sides of the middle", () => {
  for (const width of [100, 220, 430]) for (const direction of ["left", "right"]) {
    const rect = floatingDockRect({x:800,y:500}, true, 44, [area], direction, width);
    assert.equal(rect.width, width);
    assert.equal(direction === "right" ? rect.left+22 : rect.left+rect.width-22, 800);
    assert.equal(floatingDockRect({x:800,y:500}, false, 44, [area], direction, width).width,44);
  }
  assert.equal(floatingDockRect({x:800,y:500},true,44,[area],"right",2000).width,area.width-16);
});
test("the rail follows the dock's expansion direction and anchors the picker on each half of the monitor", () => {
  const bounds = { left: -960, top: -160, width: 960, height: 660 };
  for (const x of [-952, -481, -480, -479, -300, -8]) for (const y of [-138, 478]) {
    const point = { x, y }, diameter = 44;
    const { direction } = floatingDockRect(point, true, diameter, [area, bounds]);
    assert.equal(direction, x < -480 ? "right" : "left");
    const { dock, player, rail } = dockControlLayout(point, diameter, [bounds], {
      direction, side: dockPlaybackSide(point, [bounds]), expanded: true, width: 300, coverScale: 1, railHeight: 144,
    });
    assert.equal(direction === "right" ? dock.left + 22 : dock.left + dock.width - 22, x);
    assert.equal(player.width, dock.width);
    assert.ok(rail.left >= bounds.left && rail.left + rail.width <= 0);
    assert.ok(rail.top >= bounds.top && rail.top + rail.height <= 500);
    if (direction === "left") assert.ok(rail.left + rail.width < dock.left);
    else assert.ok(rail.left > dock.left + dock.width);
    const picker = dockPlaylistRect(point, diameter, [bounds], dock, player, rail);
    if (direction === "left") assert.equal(picker.left, rail.left);
    else assert.equal(picker.left + picker.width, rail.left + rail.width);
    if (picker.upwards) assert.ok(picker.top < Math.min(dock.top, player.top, rail.top));
    else assert.ok(picker.top > Math.max(dock.top + dock.height, player.top + player.height, rail.top + rail.height));
  }
});
test("skill tips stay beside the dock, overlapping playback and flipping at the screen edge", () => {
  const bounds = { left: 0, top: 0, width: 550, height: 290 };
  const point = { x: 72, y: 236 };
  const { dock, player, rail } = dockControlLayout(point, 44, [bounds], {
    direction: "right", side: "above", expanded: true, width: 360, coverScale: 1.5, railHeight: 144,
  });
  const tip = skillTipRect(point, 44, [bounds], dock, 232);
  assert.equal(tip.left + tip.width / 2, 232);
  assert.ok(tip.upwards && tip.top > player.top && tip.top < dock.top);
  const top = skillTipRect({ x: 535, y: 22 }, 44, [bounds], { ...dock, top: 0 }, 520);
  assert.ok(!top.upwards && top.top > dock.height && top.left + top.width <= bounds.width);
});
test("the rail stays on the outgoing side while the dock folds across the midpoint", () => {
  for (const direction of ["left", "right"]) {
    const point = { x: direction === "left" ? 820 : 860, y: 340 };
    const options = { direction, side: "below", width: 320, coverScale: 1.5, railHeight: 144 };
    const open = dockControlLayout(point, 44, [area], { ...options, expanded: true });
    const folding = dockControlLayout(point, 44, [area], { ...options, expanded: false });
    assert.deepEqual(folding.rail, open.rail);
    if (direction === "left") assert.ok(folding.rail.left + folding.rail.width < folding.player.left);
    else assert.ok(folding.rail.left > folding.player.left + folding.player.width);
  }
});
test("bottom fan fits the work area, expands around selection, and keeps hover after lifting", () => {
  const base = handLayout(10, settings, area);
  const raised = handLayout(10, settings, area, 4);
  assert.ok(base[0].angle < 0 && base.at(-1).angle > 0);
  assert.ok(base.every((p) => p.x-p.width/2 >= area.left && p.x+p.width/2 <= area.left+area.width));
  assert.equal(raised[4].angle, 0);
  assert.ok(raised[4].y < base[4].y);
  assert.ok(raised[3].x < base[3].x && raised[5].x > base[5].x);
  assert.equal(hoverGroupedHandIndex(base, raised[4].x, raised[4].y, raised[4], 4), 4);
  assert.equal(hoverGroupedHandIndex(base, -1, -1, raised[4], 4), -1);
});
test("side hands mirror tilt and lift inward; drag requires the outward play direction", () => {
  for (const side of ["left", "right"]) {
    const base = handLayout(4, { ...settings, side }, area);
    const active = handLayout(4, { ...settings, side }, area, 2);
    assert.equal(Math.sign(base[0].angle), side === "left" ? 1 : -1);
    assert.ok(side === "left" ? active[2].x > base[2].x : active[2].x < base[2].x);
    assert.equal(canPlayDrag(side, side === "left" ? 100 : -100, 0, 1), true);
    assert.equal(canPlayDrag(side, side === "left" ? -200 : 200, 0, 1), false);
    assert.equal(reorderIndex(base, side, base[0].x, base[3].y), 3);
  }
  assert.equal(canPlayDrag("bottom", 500, 0, 1), false);
  assert.equal(canPlayDrag("bottom", 0, -91, 1), true);
});
test("negative edge distances move cards partly off screen without changing their size or along-edge placement", () => {
  for (const side of ["bottom", "left", "right"]) {
    const inside = handLayout(4, { ...settings, side, edgeOffsetPx: 0 }, area);
    const outside = handLayout(4, { ...settings, side, edgeOffsetPx: -120 }, area);
    outside.forEach((p, i) => {
      assert.equal(p.width, inside[i].width);
      assert.equal(side === "bottom" ? p.x : p.y, side === "bottom" ? inside[i].x : inside[i].y);
      const angle = Math.abs(p.angle) * Math.PI / 180;
      const half = side === "bottom" ? (p.height*Math.cos(angle)+p.width*Math.sin(angle))/2 : (p.width*Math.cos(angle)+p.height*Math.sin(angle))/2;
      assert.ok(side === "left" ? p.x-half < area.left && p.x+half > area.left : side === "right" ? p.x+half > area.left+area.width && p.x-half < area.left+area.width : p.y+half > area.top+area.height && p.y-half < area.top+area.height);
    });
  }
});
test("hovered cards fit at their enlarged size while the resting hand keeps its negative offset", () => {
  const bounds = { left: -920, top: -200, width: 800, height: 550 };
  for (const side of ["bottom", "left", "right"]) for (const position of [0, 100]) for (const scale of [1, 3]) for (const font of [14, 24]) {
    const prefs = { ...settings, side, positionPercent: position, scale, tiltDegrees: 45, edgeOffsetPx: -120 };
    const resting = handLayout(4, prefs, bounds, -1, font);
    for (let index = 0; index < resting.length; index++) {
      const p = handLayout(4, prefs, bounds, index, font)[index];
      assert.equal(p.angle, 0);
      assert.ok(p.x-p.width*p.scale/2 >= bounds.left+12 && p.x+p.width*p.scale/2 <= bounds.left+bounds.width-12);
      assert.ok(p.y-p.height*p.scale/2 >= bounds.top+12 && p.y+p.height*p.scale/2 <= bounds.top+bounds.height-12);
    }
    assert.deepEqual(handLayout(4, prefs, bounds, -1, font), resting);
    assert.ok(handCardSize(font).height >= 220);
  }
});

test("incremental hand updates retain unchanged covers, remove discarded cards and apply new artwork", () => {
  const a = { id: "a", song: { coverDataUri: "cover-a" } }, b = { id: "b", song: { coverDataUri: "cover-b" } };
  const c = { id: "c", song: { coverDataUri: "cover-c" } };
  assert.deepEqual(mergeHandCards([a, b], [c], ["b", "c"]), [b, c]);
  assert.equal(mergeHandCards([a, b], [], ["b", "a"])[0], b);
  assert.deepEqual(mergeHandCards([a], [], []), []);
  assert.equal(mergeHandCards([], [c], ["a", "c"]), null);
});
test("the floating dock keeps its Logo center when toggled, including partially hidden screen edges", () => {
  const bounds = { left: -1280, top: -100, width: 1280, height: 900 };
  for (const diameter of [44, 76]) for (const point of [
    { x: bounds.left + 8, y: bounds.top + 8 }, { x: -8, y: 700 },
    { x: bounds.left + 500, y: 300 }, { x: -300, y: 450 },
  ]) {
    for (const expanded of [false, true]) {
      const rect = floatingDockRect(point, expanded, diameter, [bounds]);
      const center = rect.direction === "right" ? rect.left + diameter / 2 : rect.left + rect.width - diameter / 2;
      assert.equal(center, point.x);
      assert.equal(rect.top + diameter / 2, point.y);
      assert.equal(rect.direction, point.x < bounds.left + bounds.width / 2 ? "right" : "left");
    }
  }
  assert.deepEqual(settleDockPoint({ x: bounds.left + 2, y: 300 }, 44, [bounds]), { x: bounds.left + 8, y: 300 });
  assert.deepEqual(settleDockPoint({ x: -2, y: 300 }, 44, [bounds]), { x: -8, y: 300 });
});
test("narrow and negative-origin work areas fit dense hands and extreme relative positions", () => {
  for (const side of ["bottom", "left", "right"]) for (const position of [0,100]) for (const tiltDegrees of [0,12,45]) {
    const bounds = { left: -920, top: -200, width: 800, height: 550 };
    const poses = handLayout(100, { ...settings, side, positionPercent: position, tiltDegrees, scale: 3 }, bounds, 50);
    assert.ok(poses.every((p) => Number.isFinite(p.x) && Number.isFinite(p.y)));
    assert.ok(poses.every((p) => {
      const angle = Math.abs(p.angle) * Math.PI / 180;
      const dx = (p.width*Math.cos(angle)+p.height*Math.sin(angle))*p.scale/2;
      const dy = (p.height*Math.cos(angle)+p.width*Math.sin(angle))*p.scale/2;
      return p.x-dx >= bounds.left && p.x+dx <= bounds.left+bounds.width && p.y-dy >= bounds.top && p.y+dy <= bounds.top+bounds.height;
    }), `${side}, position ${position}, tilt ${tiltDegrees}`);
  }
});
test("dragging across hand slots shifts neighbors immediately and leaves the saved order unchanged until release", () => {
  const cards = ["a", "b", "c", "d"].map((id) => ({ id }));
  for (const side of ["bottom", "left", "right"]) {
    const poses = handLayout(cards.length, { ...settings, side }, area);
    const target = reorderIndex(poses, side, poses[3].x, poses[3].y);
    const preview = reorderCards(cards, "b", target);
    assert.deepEqual(preview.map((card) => card.id), ["a", "c", "d", "b"]);
    assert.equal(preview[1], cards[2]);
    assert.deepEqual(reorderCards(cards, "b", 0).map((card) => card.id), ["b", "a", "c", "d"]);
    assert.deepEqual(cards.map((card) => card.id), ["a", "b", "c", "d"]);
  }
});

test("merged intake previews reserve a hand slot and refilling moves the existing hand smoothly between poses", () => {
  const hand = { ...settings, enabled:true }, discovery = { ...settings, enabled:true, merged:true };
  const cards = [{id:"d1",discovery:true},{id:"d2",discovery:true},{id:"d3",discovery:true},{id:"h1"},{id:"h2"}];
  for (const side of ["bottom","left","right"]) {
    const prefs = {...hand,side}; const base = groupedHandLayout(cards,prefs,discovery,area);
    const point = base[3];
    assert.equal(handIntakeIndex(cards,base,prefs,discovery,area,point.x,point.y),1);
    const preview = reorderHandGroups(cards,"d2",1,1);
    assert.deepEqual(preview.map(c=>c.id),["d1","d3","h1","d2","h2"]);
    const poses = groupedHandLayout(preview,prefs,discovery,area);
    assert.notDeepEqual(poses[2],base[3]);
    const refilled = preview.filter(c=>c.discovery).concat({id:"new",discovery:true},preview.filter(c=>!c.discovery));
    const filled = groupedHandLayout(refilled,prefs,discovery,area);
    assert.notDeepEqual(filled[3],poses[2]);
    assert.deepEqual(cards.map(c=>c.id),["d1","d2","d3","h1","h2"]);
  }
});

test("separate hands share focus priority and keep collection available when the ordinary hand is empty", () => {
  const hand = {...settings,enabled:true}, discovery = {...settings,side:"left",enabled:true,merged:false};
  const cards = [{id:"d1",discovery:true},{id:"d2",discovery:true},{id:"h1"}];
  const poses = groupedHandLayout(cards,hand,discovery,area);
  assert.equal(hoverGroupedHandIndex(poses,poses[2].x,poses[2].y,poses[0],0),2);
  const onlyDiscovery = cards.slice(0,2), empty = handLayout(1,hand,area)[0];
  assert.equal(handIntakeIndex(onlyDiscovery,poses.slice(0,2),hand,discovery,area,empty.x,empty.y),0);
  assert.equal(handIntakeIndex(cards,poses,{...hand,enabled:false},discovery,area,empty.x,empty.y),null);
  const sameEdge = groupedHandLayout(cards,hand,{...discovery,side:"bottom"},area);
  assert.ok(sameEdge[2].x > sameEdge[1].x);
});
