export async function inflateZlib(compressedBytes: Uint8Array): Promise<Uint8Array> {
  const ds = new DecompressionStream('deflate');
  const writer = ds.writable.getWriter();
  const safeCopy = new Uint8Array(compressedBytes);
  const writePromise = writer.write(safeCopy).then(() => writer.close());
  const abPromise = new Response(ds.readable).arrayBuffer();
  const [, ab] = await Promise.all([writePromise, abPromise]);
  return new Uint8Array(ab);
}

interface ParsedTile {
  tx: number;
  ty: number;
  tw: number;
  th: number;
  codec: number;
  data: Uint8Array;
}

type DecodedTileOp =
  | { kind: 'solid'; tile: ParsedTile; r: number; g: number; b: number }
  | { kind: 'rgba'; tile: ParsedTile; imgData: ImageData }
  | { kind: 'bitmap'; tile: ParsedTile; bmp: ImageBitmap };

export interface TileDeltaApplyContext {
  canvas: HTMLCanvasElement;
  hasFullFrame: boolean;
  isActive: () => boolean;
}

/**
 * Dekoduje paczkę kafelków `TDT1` (16-bajtowy nagłówek + kafelki 13 B + payload)
 * na docelowe płótno `<canvas>`. Zwraca `true`, jeśli płótno zostało zaktualizowane.
 */
export async function applyTdt1TileBatch(
  payload: Uint8Array,
  ctxInfo: TileDeltaApplyContext,
): Promise<{ rendered: boolean; isKeyframe: boolean }> {
  if (payload.byteLength < 16) {
    return { rendered: false, isKeyframe: false };
  }
  if (
    payload[0] !== 0x54 ||
    payload[1] !== 0x44 ||
    payload[2] !== 0x54 ||
    payload[3] !== 0x31
  ) {
    return { rendered: false, isKeyframe: false };
  }

  const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const canvasW = dv.getUint16(8, true);
  const canvasH = dv.getUint16(10, true);
  const flags = payload[12] ?? 0;
  const isKeyframe = (flags & 1) !== 0;
  const tileCount = dv.getUint16(14, true);

  if (canvasW <= 0 || canvasH <= 0 || tileCount === 0) {
    return { rendered: false, isKeyframe };
  }

  const { canvas, hasFullFrame, isActive } = ctxInfo;
  if (!isKeyframe && (!hasFullFrame || canvas.width !== canvasW || canvas.height !== canvasH)) {
    return { rendered: false, isKeyframe };
  }

  const parsedTiles: ParsedTile[] = [];
  let offset = 16;
  for (let i = 0; i < tileCount; i += 1) {
    if (offset + 13 > payload.byteLength) {
      return { rendered: false, isKeyframe };
    }
    const tx = dv.getUint16(offset, true);
    const ty = dv.getUint16(offset + 2, true);
    const tw = dv.getUint16(offset + 4, true);
    const th = dv.getUint16(offset + 6, true);
    const codec = payload[offset + 8] ?? 255;
    const dataLen = dv.getUint32(offset + 9, true);
    offset += 13;

    if (offset + dataLen > payload.byteLength || tw === 0 || th === 0) {
      return { rendered: false, isKeyframe };
    }
    const data = payload.subarray(offset, offset + dataLen);
    offset += dataLen;
    parsedTiles.push({ tx, ty, tw, th, codec, data });
  }

  const bitmapsToClose: ImageBitmap[] = [];
  try {
    const decodedTasks = parsedTiles.map(async (tile): Promise<DecodedTileOp | null> => {
      if (tile.codec === 0) {
        if (tile.data.length < 3) return null;
        return {
          kind: 'solid',
          tile,
          r: tile.data[0] ?? 0,
          g: tile.data[1] ?? 0,
          b: tile.data[2] ?? 0,
        };
      }
      if (tile.codec === 1) {
        const filtered = await inflateZlib(tile.data);
        const rowRgbLen = tile.tw * 3;
        const expectedLen = rowRgbLen * tile.th;
        if (filtered.length !== expectedLen) return null;

        const rgba = new Uint8ClampedArray(tile.tw * tile.th * 4);
        for (let row = 0; row < tile.th; row += 1) {
          const srcOff = row * rowRgbLen;
          const dstOff = row * tile.tw * 4;
          let r = filtered[srcOff] ?? 0;
          let g = filtered[srcOff + 1] ?? 0;
          let b = filtered[srcOff + 2] ?? 0;
          rgba[dstOff] = r;
          rgba[dstOff + 1] = g;
          rgba[dstOff + 2] = b;
          rgba[dstOff + 3] = 255;

          for (let col = 1; col < tile.tw; col += 1) {
            const s = srcOff + col * 3;
            const d = dstOff + col * 4;
            r = ((filtered[s] ?? 0) + r) & 0xff;
            g = ((filtered[s + 1] ?? 0) + g) & 0xff;
            b = ((filtered[s + 2] ?? 0) + b) & 0xff;
            rgba[d] = r;
            rgba[d + 1] = g;
            rgba[d + 2] = b;
            rgba[d + 3] = 255;
          }
        }
        return { kind: 'rgba', tile, imgData: new ImageData(rgba, tile.tw, tile.th) };
      }
      if (tile.codec === 2) {
        const blob = new Blob([new Uint8Array(tile.data)], { type: 'image/jpeg' });
        const bmp = await createImageBitmap(blob);
        bitmapsToClose.push(bmp);
        return { kind: 'bitmap', tile, bmp };
      }
      return null;
    });

    const ops = await Promise.all(decodedTasks);
    if (!isActive()) {
      return { rendered: false, isKeyframe };
    }
    if (!isKeyframe && (!hasFullFrame || canvas.width !== canvasW || canvas.height !== canvasH)) {
      return { rendered: false, isKeyframe };
    }

    if (isKeyframe && (canvas.width !== canvasW || canvas.height !== canvasH)) {
      canvas.width = canvasW;
      canvas.height = canvasH;
      canvas.style.aspectRatio = `${canvasW} / ${canvasH}`;
    }

    const ctx = canvas.getContext('2d', { alpha: false });
    if (ctx) {
      for (const op of ops) {
        if (!op) continue;
        if (op.kind === 'solid') {
          ctx.fillStyle = `rgb(${op.r}, ${op.g}, ${op.b})`;
          ctx.fillRect(op.tile.tx, op.tile.ty, op.tile.tw, op.tile.th);
        } else if (op.kind === 'rgba') {
          ctx.putImageData(op.imgData, op.tile.tx, op.tile.ty);
        } else if (op.kind === 'bitmap') {
          ctx.drawImage(op.bmp, op.tile.tx, op.tile.ty, op.tile.tw, op.tile.th);
        }
      }
    }

    return { rendered: true, isKeyframe };
  } finally {
    for (const bmp of bitmapsToClose) {
      try {
        bmp.close();
      } catch {
        // ignoruj
      }
    }
  }
}
