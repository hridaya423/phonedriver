package dev.phonedriver.agent;

/** Run by `test.sh`: when the agent may take Android's activity controller and when it may give it back (D1146). */
public final class ControllerSlotTest {
    private static int failures;

    private static void check(boolean ok, String what) {
        if (!ok) {
            failures++;
            System.out.println("FAIL " + what);
        }
    }

    public static void main(String[] args) {
        String ours = "  mController=android.app.IActivityController$Stub$Proxy@1a2b mControllerIsAMonkey=false";
        String monkey = "  mController=com.android.commands.monkey.Monkey$ActivityController@9f mControllerIsAMonkey=true";
        String dead = "  mController=android.app.IActivityController$Stub$Proxy@77 mControllerIsAMonkey=false";

        check(ControllerSlot.mayClaim(null, null, null), "an empty slot is taken");
        check(!ControllerSlot.mayClaim(monkey, null, null), "monkey's controller is never replaced");
        check(!ControllerSlot.mayClaim(monkey, ours, ours), "monkey's controller is never replaced, whatever was written");
        check(ControllerSlot.mayClaim(dead, null, dead), "the dead controller an ended agent wrote down is replaced");
        check(!ControllerSlot.mayClaim(ours, ours, ours), "a controller this agent holds is not set again");
        check(!ControllerSlot.mayClaim(dead, ours, null), "a controller nobody wrote down is another tool's");

        check(ControllerSlot.mayRelease(ours, ours), "the controller this agent holds is given back");
        check(!ControllerSlot.mayRelease(monkey, ours), "a controller another tool took since is left alone");
        check(!ControllerSlot.mayRelease(null, ours), "an empty slot is left empty");
        check(!ControllerSlot.mayRelease(ours, null), "nothing is given back by an agent that never held it");

        if (failures > 0) {
            System.out.println(failures + " failed");
            System.exit(1);
        }
        System.out.println("ok ControllerSlotTest");
    }

    private ControllerSlotTest() {}
}
