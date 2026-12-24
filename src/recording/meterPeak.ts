import type { CaptureTick } from "../bindings";

export function meterPeak(tick: CaptureTick): number {
  return Math.max(tick.peak ?? 0, tick.speaker_peak ?? 0);
}
