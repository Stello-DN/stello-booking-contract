# stello-booking-contract · Architecture

Constructor configuration controls the booking lifecycle. Inspect src/ for authorization and state transitions from booking through escrow, check-in, completion and split. API consumers must reconcile transaction results before retrying. Keep storage compatible with existing deployments.
