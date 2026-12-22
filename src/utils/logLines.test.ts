import {describe, expect, it} from "vitest";
import {classifyLine, matchLevel, sourceClass} from "./logLines";

describe("logLines", () => {
  it("classifies error / warn / info", () => {
    expect(classifyLine("2026 ERROR spring: failed to start")).toBe("error");
    expect(classifyLine("java.lang.IllegalStateException")).toBe("error");
    expect(classifyLine("WARN  slow query detected")).toBe("warn");
    expect(classifyLine("INFO  Started DemoApplication")).toBe("info");
    expect(classifyLine("harmless line")).toBe("info");
  });

  it("filters by level", () => {
    expect(matchLevel("anything", "all")).toBe(true);
    expect(matchLevel("INFO ok", "info")).toBe(true);
    expect(matchLevel("INFO ok", "error")).toBe(false);
    expect(matchLevel("ERROR boom", "error")).toBe(true);
  });

  it("maps source tags", () => {
    expect(sourceClass("[mvn] compiling")).toBe("mvn");
    expect(sourceClass("stdout")).toBe("app");
  });
});
