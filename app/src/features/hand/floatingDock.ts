import type { HandRect, HandSettings } from "../../types";
import type { CardPose } from "./handLayout";

export interface DockPoint { x: number; y: number }
export type DockDirection = "left" | "right";
export const dockPanelGap = (diameter: number) => diameter * 3.5 / 11;
export function dockPlaybackSide(point: DockPoint, areas: HandRect[]): "above" | "below" {
  const area = dockArea(point, areas);
  return point.y < area.top + area.height / 2 ? "below" : "above";
}
export function dockPlaybackHeight(diameter: number, coverScale = 1) { return Math.max(diameter, diameter * (coverScale + .5)); }
export function dockPlaybackRect(point: DockPoint, diameter: number, areas: HandRect[], direction: DockDirection, side: "above" | "below", coverScale = 1, bodyWidth = diameter * 8) {
  const area = dockArea(point, areas), width = Math.min(bodyWidth, area.width - 16), height = dockPlaybackHeight(diameter, coverScale);
  const left = direction === "right" ? point.x - diameter / 2 : point.x + diameter / 2 - width;
  const top = side === "above" ? point.y - diameter / 2 - dockPanelGap(diameter) - height : point.y + diameter / 2 + dockPanelGap(diameter);
  return { left: clamp(left, area.left, area.left + area.width - width), top: clamp(top, area.top, area.top + area.height - height), width, height };
}

export function dockControlLayout(point: DockPoint, diameter: number, areas: HandRect[], options: {
  direction: DockDirection; side: "above" | "below"; expanded: boolean; width: number; coverScale: number; railHeight: number;
}) {
  const { direction, side, expanded, width, coverScale, railHeight } = options;
  const area = dockArea(point, areas), gap = dockPanelGap(diameter);
  const right = area.left + area.width, bottom = area.top + area.height;
  const available = direction === "right" ? right - point.x + diameter / 2 : point.x + diameter / 2 - area.left;
  const bodyWidth = railHeight
    ? Math.max(diameter, Math.min(Math.max(width, diameter * 6), Math.min(available, area.width - 16) - diameter - gap))
    : width;
  const dock = floatingDockRect(point, expanded, diameter, areas, direction, bodyWidth);
  const player = dockPlaybackRect(point, diameter, areas, direction, side, coverScale, bodyWidth);
  const leading = Math.min(dock.left, player.left);
  const trailing = Math.max(dock.left + dock.width, player.left + player.width);
  // Keep the outgoing side until the dock finishes folding, including during a drag.
  const railLeft = direction === "right" ? trailing + gap : leading - gap - diameter;
  const height = Math.min(railHeight, area.height);
  const railTop = side === "above" ? Math.max(dock.top + dock.height, player.top + player.height) - height : Math.min(dock.top, player.top);
  return { dock, player, rail: {
    left: clamp(railLeft, area.left, right - diameter), top: clamp(railTop, area.top, bottom - height),
    width: diameter, height, maxHeight: area.height,
  } };
}

// The tooltip may cover playback controls. Anchor it to the skill inside the shared native surface.
export function skillTipRect(point: DockPoint, diameter: number, areas: HandRect[], dock: HandRect, center: number) {
  const area = dockArea(point, areas);
  const gap = diameter * .18, margin = 8;
  const width = Math.min(diameter * 7, area.width - margin * 2);
  const reach = Math.max(dock.width, diameter * 6) + diameter / 2;
  const left = clamp(center - width / 2, Math.max(area.left + margin, point.x - reach),
    Math.min(area.left + area.width - margin - width, point.x + reach - width));
  const upwards = dock.top - gap - area.top >= diameter * 2 + margin;
  return { left, width, upwards, top: upwards ? dock.top - gap : dock.top + dock.height + gap };
}
export function dockPlaylistRect(point: DockPoint, diameter: number, areas: HandRect[], dock: HandRect, player?: HandRect, rail?: HandRect) {
  const area = dockArea(point, areas);
  const margin = 8, gap = dockPanelGap(diameter), top = area.top + margin, bottom = area.top + area.height - margin;
  const width = Math.min(diameter * 7, area.width - margin * 2);
  const preferredHeight = diameter * 5.5;
  let above = player?.top ?? dock.top;
  let below = (player?.top ?? dock.top) + (player?.height ?? dock.height);
  above = Math.min(above, dock.top, rail?.top ?? dock.top) - gap;
  below = Math.max(below, dock.top + dock.height, rail ? rail.top + rail.height : dock.top + dock.height) + gap;
  if (Math.max(above - top, bottom - below) < diameter * 3.5) {
    above = dock.top - gap;
    below = dock.top + dock.height + gap;
  }
  const upwards = above - top > bottom - below;
  const anchor = rail ?? dock;
  const alignRight = rail ? rail.left >= dock.left : point.x < area.left + area.width / 2;
  const left = alignRight ? anchor.left + anchor.width - width : anchor.left;
  return {
    left: clamp(left, area.left + margin, area.left + area.width - width - margin),
    top: upwards ? above : below,
    width,
    maxHeight: Math.max(0, Math.min(preferredHeight, upwards ? above - top : bottom - below)),
    upwards,
  };
}
const clamp = (value: number, low: number, high: number) => Math.max(low, Math.min(high, value));

export function dockArea(point: DockPoint, areas: HandRect[]): HandRect {
  return areas.reduce((nearest, area) => {
    const distance = (rect: HandRect) => Math.hypot(
      point.x - clamp(point.x, rect.left, rect.left + rect.width),
      point.y - clamp(point.y, rect.top, rect.top + rect.height),
    );
    return distance(area) < distance(nearest) ? area : nearest;
  });
}

export function defaultDockPoint(poses: CardPose[], side: HandSettings["side"], area: HandRect, diameter: number): DockPoint {
  const radius = diameter / 2;
  if (side === "bottom") return { x: area.left + area.width / 2, y: area.top + area.height - radius - 10 };
  const y = poses.length ? Math.min(...poses.map((p) => p.y - p.height / 2)) - radius - 18 : area.top + area.height / 2;
  return { x: side === "left" ? area.left + radius + 10 : area.left + area.width - radius - 10,
    y: clamp(y, area.top + radius + 10, area.top + area.height - radius - 10) };
}

export function floatingDockRect(point: DockPoint, expanded: boolean, diameter: number, areas: HandRect[], direction?: DockDirection, expandedWidth = diameter * 4.5) {
  const area = dockArea(point, areas);
  direction ??= point.x < area.left + area.width / 2 ? "right" : "left";
  const width = Math.min(expanded ? Math.max(diameter, expandedWidth) : diameter, area.width - 16);
  const left = direction === "right" ? point.x - diameter / 2 : point.x + diameter / 2 - width;
  const top = point.y - diameter / 2;
  return { direction, left, top, width, height: diameter,
    edges: {
      left: left <= area.left,
      right: left + width >= area.left + area.width,
      top: top <= area.top,
      bottom: top + diameter >= area.top + area.height,
    } };
}

export function settleDockPoint(point: DockPoint, diameter: number, areas: HandRect[]): DockPoint {
  const area = dockArea(point, areas), radius = diameter / 2;
  const settle = (value: number, start: number, length: number) => {
    if (value < start + radius + 12) return start + 8;
    if (value > start + length - radius - 12) return start + length - 8;
    return clamp(value, start + radius, start + length - radius);
  };
  return { x: settle(point.x, area.left, area.width), y: clamp(point.y, area.top + radius, area.top + area.height - radius) };
}
