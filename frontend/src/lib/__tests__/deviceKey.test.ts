import { describe, expect, it } from "vitest";
import { base64UrlToBytes, bytesToBase64Url, CHALLENGE_MESSAGE_PREFIX } from "@/lib/deviceKey";

describe("deviceKey base64url helpers", () => {
  it("round-trips binary buffers without padding", () => {
    const sample = new Uint8Array([0x04, 0x00, 0xfb, 0xff, 0xfe, 0x3e, 0x3f, 0x10]);
    const encoded = bytesToBase64Url(sample);
    expect(encoded).not.toContain("+");
    expect(encoded).not.toContain("/");
    expect(encoded).not.toContain("=");
    expect(Array.from(base64UrlToBytes(encoded))).toEqual(Array.from(sample));
  });

  it("matches backend challenge prefix contract", () => {
    expect(CHALLENGE_MESSAGE_PREFIX).toBe("coinsent-auth-v1:");
  });
});
