package ai.neha.android;

/** The subscription states a direct Space can persist between foreground bridge sessions. */
final class DirectPushState {

    enum Subscription {
        PENDING,
        ACTIVE,
        FAILED
    }

    private DirectPushState() {}

    /**
     * A direct Space may receive its distributor endpoint while no bridge is
     * running. The endpoint is kept and subscribed the next time the Space is
     * open; a hosted Space can always use its ordinary HTTPS transport.
     */
    static Subscription afterEndpoint(boolean direct, boolean subscribed) {
        if (direct && !subscribed) return Subscription.PENDING;
        return subscribed ? Subscription.ACTIVE : Subscription.FAILED;
    }
}
