import { useEffect, useRef, type CSSProperties } from "react";
import type { MascotCharacter } from "./config";
import { MASCOT_FRAME_COUNT, MASCOT_PREVIEWS } from "./mascots";
import { posePosition, startMascotPreview } from "./mascot-motion";

/** The Dock's poses at a fixed cell size, animated only while the tile is visible. */
export function MascotPreview({ character, enabled = true }: { character: MascotCharacter; enabled?: boolean }) {
  const root = useRef<HTMLSpanElement>(null);
  const actor = useRef<HTMLSpanElement>(null);
  const sprite = useRef<HTMLSpanElement>(null);
  const preview = MASCOT_PREVIEWS[character];
  useEffect(() => {
    if (enabled && root.current && actor.current && sprite.current) {
      return startMascotPreview(root.current, actor.current, sprite.current, character, MASCOT_FRAME_COUNT);
    }
  }, [character, enabled]);
  return <span ref={root} className="preview-screen preview-screen-mascot" data-character={character} aria-hidden="true">
    <span className="mascot-shadow" />
    <span className="mascot-anchor" style={{ width: preview.width * 2.8, height: preview.height * 2.8 }}>
      <span ref={actor} className="mascot-actor">
        <span ref={sprite} className="mascot-sprite" style={{
          backgroundImage: `url(${preview.src})`, backgroundSize: `${MASCOT_FRAME_COUNT * 100}% 100%`,
          backgroundPosition: posePosition(2, MASCOT_FRAME_COUNT),
        } as CSSProperties} />
      </span>
    </span>
  </span>;
}
