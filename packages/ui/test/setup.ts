import "@testing-library/jest-dom/vitest";
import { afterEach } from "vitest";
import { resetBlinkyReactionsForTest } from "../src/shared/BrandMascot";

afterEach(() => {
  resetBlinkyReactionsForTest();
});
