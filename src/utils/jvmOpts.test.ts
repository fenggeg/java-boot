import {describe, expect, it} from "vitest";
import {
  DEFAULT_PRESET_IDX,
  MEM_PRESETS,
  buildMavenOpts,
  matchPreset,
  parseAll,
} from "./jvmOpts";

describe("jvmOpts", () => {
  it("returns defaults for empty input", () => {
    const p = parseAll(null);
    expect(p.xms).toBeNull();
    expect(p.xmx).toBeNull();
    expect(p.port).toEqual({enabled: false, port: null});
    expect(p.debug).toEqual({enabled: false, port: 5005, suspend: false});
    expect(p.rest).toBe("");
  });

  it("parses memory / port / debug / rest tokens", () => {
    const p = parseAll(
      "-Xms256m -Xmx1g -Dserver.port=9090 " +
        "-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=*:5005 " +
        "-Dfoo=bar --debug"
    );
    expect(p.xms).toBe(256);
    expect(p.xmx).toBe(1024);
    expect(p.port).toEqual({enabled: true, port: 9090});
    expect(p.debug).toEqual({enabled: true, port: 5005, suspend: true});
    expect(p.rest).toBe("-Dfoo=bar --debug");
  });

  it("builds and re-parses maven opts", () => {
    const built = buildMavenOpts(
      256,
      512,
      {enabled: true, port: 8080},
      {enabled: true, port: 5005, suspend: false},
      "-Ddebug=true --server.port=9099"
    );
    expect(built).toContain("-Xms256m");
    expect(built).toContain("-Xmx512m");
    expect(built).toContain("-Dserver.port=8080");
    expect(built).toContain("suspend=n");
    expect(built).toContain("-Ddebug=true");

    const p = parseAll(built);
    expect(p.xms).toBe(256);
    expect(p.xmx).toBe(512);
    expect(p.port).toEqual({enabled: true, port: 8080});
    expect(p.debug).toEqual({enabled: true, port: 5005, suspend: false});
    expect(p.rest).toContain("-Ddebug=true");
  });

  it("omits disabled options", () => {
    const built = buildMavenOpts(
      null,
      null,
      {enabled: false, port: 8080},
      {enabled: false, port: 5005, suspend: false},
      ""
    );
    expect(built).toBe("");
  });

  it("matches presets", () => {
    const preset = MEM_PRESETS[DEFAULT_PRESET_IDX]!;
    expect(matchPreset(preset.xms, preset.xmx)).toBe(DEFAULT_PRESET_IDX);
    expect(matchPreset(123, 456)).toBe(-1);
  });
});
