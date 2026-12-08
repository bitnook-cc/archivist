import { describe, expect, it } from "vitest";
import { displayTitle } from "./index";

describe("displayTitle", () => {
  it("adds the volume only when the title doesn't name it", () => {
    expect(displayTitle("Saga", { volume: "3" })).toBe("Saga, Vol. 3");
    expect(displayTitle("Saga v03", { volume: "3" })).toBe("Saga v03");
    expect(displayTitle("Saga Vol. 3", { volume: "3" })).toBe("Saga Vol. 3");
    expect(displayTitle("Saga #3", { volume: "3" })).toBe("Saga #3");
    expect(displayTitle("Saga 003", { volume: "3" })).toBe("Saga 003");
    expect(displayTitle("Saga v2 (2013)", { volume: "2" })).toBe("Saga v2 (2013)");
    expect(displayTitle("2001 Nights", { volume: "1" })).toBe("2001 Nights, Vol. 1");
    expect(displayTitle("Saga v1", { volume: "2" })).toBe("Saga v1, Vol. 2");
    expect(displayTitle("Saga 3A", { volume: "3A" })).toBe("Saga 3A");
    expect(displayTitle("Saga", {})).toBe("Saga");
  });
});
