package ai.neha.android;

import android.content.Context;
import androidx.annotation.NonNull;
import androidx.work.Constraints;
import androidx.work.ExistingPeriodicWorkPolicy;
import androidx.work.ExistingWorkPolicy;
import androidx.work.NetworkType;
import androidx.work.OneTimeWorkRequest;
import androidx.work.PeriodicWorkRequest;
import androidx.work.WorkManager;
import androidx.work.Worker;
import androidx.work.WorkerParameters;
import java.util.concurrent.TimeUnit;

/**
 * WorkManager fallback and battery-saving poller for the built-in Push Relay.
 *
 * <p>The periodic request runs every 15 minutes while any built-in Space is
 * active. In real-time mode it backs up the foreground stream; in battery-saving
 * mode it is the only delivery path, so no ongoing notification is shown.
 */
public class PushPollWorker extends Worker {

    private static final String UNIQUE_PERIODIC = "neha_push_poll";
    private static final String UNIQUE_NOW = "neha_push_poll_now";

    public PushPollWorker(@NonNull Context context, @NonNull WorkerParameters params) {
        super(context, params);
    }

    @NonNull
    @Override
    public Result doWork() {
        try {
            return BuiltInPushManager.pollAll(getApplicationContext())
                ? Result.success()
                : Result.retry();
        } catch (RuntimeException failed) {
            return Result.retry();
        }
    }

    static void schedulePeriodic(Context context) {
        try {
            Constraints constraints = new Constraints.Builder()
                .setRequiredNetworkType(NetworkType.CONNECTED)
                .build();
            PeriodicWorkRequest request = new PeriodicWorkRequest.Builder(
                PushPollWorker.class,
                15,
                TimeUnit.MINUTES
            )
                .setConstraints(constraints)
                .build();
            WorkManager.getInstance(context).enqueueUniquePeriodicWork(
                UNIQUE_PERIODIC,
                ExistingPeriodicWorkPolicy.KEEP,
                request
            );
        } catch (RuntimeException ignored) {
            // WorkManager may be unavailable in direct-boot or teardown states.
        }
    }

    static void scheduleOneTime(Context context) {
        try {
            Constraints constraints = new Constraints.Builder()
                .setRequiredNetworkType(NetworkType.CONNECTED)
                .build();
            OneTimeWorkRequest request = new OneTimeWorkRequest.Builder(PushPollWorker.class)
                .setConstraints(constraints)
                .build();
            WorkManager.getInstance(context).enqueueUniqueWork(
                UNIQUE_NOW,
                ExistingWorkPolicy.REPLACE,
                request
            );
        } catch (RuntimeException ignored) {
            // WorkManager may be unavailable in direct-boot or teardown states.
        }
    }

    static void cancelAll(Context context) {
        try {
            WorkManager manager = WorkManager.getInstance(context);
            manager.cancelUniqueWork(UNIQUE_PERIODIC);
            manager.cancelUniqueWork(UNIQUE_NOW);
        } catch (RuntimeException ignored) {
            // WorkManager may be unavailable in direct-boot or teardown states.
        }
    }
}
