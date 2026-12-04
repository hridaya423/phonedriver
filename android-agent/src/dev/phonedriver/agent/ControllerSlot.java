package dev.phonedriver.agent;

/**
 * When the agent may take Android's one activity controller and when it may give it back, from the controller's line in
 * `dumpsys activity processes` (decisions D681, D1146). Setting the controller replaces whoever holds it without
 * telling them, so another tool's controller is never replaced or cleared.
 */
final class ControllerSlot {
    /**
     * @param held the line `dumpsys` shows now, or null when no controller is set
     * @param ours the line read after this agent set its own, or null when it has not
     * @param written the line the last agent on this device wrote down after it set its own
     */
    static boolean mayClaim(String held, String ours, String written) {
        return held == null || !held.equals(ours) && held.equals(written);
    }

    /** Only the controller this agent set, and still holds, is cleared. */
    static boolean mayRelease(String held, String ours) {
        return ours != null && ours.equals(held);
    }

    private ControllerSlot() {}
}
