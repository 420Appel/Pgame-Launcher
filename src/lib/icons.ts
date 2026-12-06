import type { Component } from "svelte";
import {
  Tag, Star, Heart, Flame, Bookmark, Gamepad2, Sparkles, Crown, Ghost, Moon, Sun, Zap, Flag, Clock, Trophy, BookOpen,
} from "@lucide/svelte";

/** Same ids and order as `FILTER_ICONS` in the Rust settings. */
export const FILTER_ICON_IDS: readonly string[] = [
  "tag", "star", "heart", "flame", "bookmark", "gamepad", "sparkles", "crown",
  "ghost", "moon", "sun", "zap", "flag", "clock", "trophy", "book",
];

export const filterIcon: Record<string, Component> = {
  tag: Tag, star: Star, heart: Heart, flame: Flame, bookmark: Bookmark, gamepad: Gamepad2, sparkles: Sparkles,
  crown: Crown, ghost: Ghost, moon: Moon, sun: Sun, zap: Zap, flag: Flag, clock: Clock, trophy: Trophy, book: BookOpen,
};
