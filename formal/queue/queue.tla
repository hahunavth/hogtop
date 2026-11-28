------------------------------- MODULE queue -------------------------------
\* A model of hogtop's queue: record files, the state.lock pass, admission,
\* --max-wait, crashes and nested calls. See README.md for the mapping to
\* src/queue and src/run.rs.
EXTENDS Integers, FiniteSets, Sequences, TLC

CONSTANTS Calls, Persons, MediumCalls, LargeCalls, SmallCalls, ReqB,
          Budget, SmallBudget, MaxTime, Break, PollFair

NoCostCheck == 1
SkipSmallest == 2
CounterTicket == 3

ASSUME Calls # {}
ASSUME SmallBudget >= 1 /\ SmallBudget <= Budget
ASSUME MaxTime >= 0

CallClass(c) == IF c \in Persons THEN "person" ELSE "agent"
CallCost(c) == IF c \in LargeCalls THEN Budget + 1
              ELSE IF c \in MediumCalls THEN Budget
              ELSE 1
CallBudget(c) == IF c \in SmallCalls THEN SmallBudget ELSE Budget
CallReq(c) == IF c \in ReqB THEN 2 ELSE 1

\* The first ticket of an empty queue is 0, as Snapshot.next_ticket is.
TicketMax == Cardinality(Calls)
Tickets == 0..TicketMax
KEEP == 2

VARIABLES
  kind,        \* record at each ticket: none, waiting, kept, holder, damaged
  points,      \* budget points of a holder record
  keptUntil,   \* end of a kept place
  recOwner,    \* call that wrote the record; 0 when the record is absent
  stage,       \* new, waiting, holder, kept, done
  wrapperAlive,
  childAlive,
  spawned,
  ticketOf,    \* the ticket a call owns, or -1
  now,
  temp,        \* calls whose write left a temporary file
  afterPass,   \* the last queue action was a read-decide-write pass
  budgetFloor, \* smallest live budget at the last admission
  ticketOrdered,
  nestedDone

vars == <<kind, points, keptUntil, recOwner, stage, wrapperAlive, childAlive,
          spawned, ticketOf, now, temp, afterPass, budgetFloor, ticketOrdered,
          nestedDone>>

RECURSIVE MaxSet(_), MinSet(_)
MaxSet(S) == CHOOSE x \in S : \A y \in S : x >= y
MinSet(S) == CHOOSE x \in S : \A y \in S : x <= y

Present == {t \in Tickets : kind[t] # "none"}
MaxOnDisk == MaxSet({-1} \union Present)

\* Home::read takes the next ticket before the same pass drops dead records.
\* The counter break is a ticket counter in the process, not on disk: every
\* call starts it at 0 and hands out a ticket that may already be live.
NextTicket == IF Break = CounterTicket
             THEN 0
             ELSE MaxOnDisk + 1

\* A record is live while its process or one of the command's children holds
\* the flock. LockLive is the kernel's answer, not a flag in the file.
LockLive(t) ==
  /\ kind[t] \in {"waiting", "holder"}
  /\ recOwner[t] \in Calls
  /\ IF kind[t] = "holder"
     THEN wrapperAlive[recOwner[t]] \/ childAlive[recOwner[t]]
     ELSE wrapperAlive[recOwner[t]]

LiveHolders == {t \in Tickets : kind[t] = "holder" /\ LockLive(t)}
LiveLine == {t \in Tickets : kind[t] = "waiting" /\ LockLive(t)}

RECURSIVE SumFrom(_, _)
SumFrom(i, S) == IF i > TicketMax THEN 0
                 ELSE (IF i \in S THEN points[i] ELSE 0) + SumFrom(i + 1, S)
SumPoints(S) == SumFrom(0, S)

\* admission.rs: Drop decisions for dead, damaged and expired records.
DropSet ==
  {t \in Tickets :
     \/ kind[t] = "damaged"
     \/ (kind[t] \in {"waiting", "holder"} /\ ~LockLive(t))
     \/ (kind[t] = "kept" /\ keptUntil[t] <= now)}

RankFor(owner, t) == IF CallClass(owner[t]) = "person" THEN 0 ELSE 1
Before(owner, t, u) ==
  \/ RankFor(owner, t) < RankFor(owner, u)
  \/ RankFor(owner, t) = RankFor(owner, u) /\ t <= u

RECURSIVE SortLineFor(_, _)
SortLineFor(S, owner) ==
  IF S = {} THEN <<>>
  ELSE LET h == CHOOSE t \in S :
                    \A u \in S : Before(owner, t, u)
       IN <<h>> \o SortLineFor(S \ {h}, owner)

AdmitPointsFor(owner, t, B) ==
  IF CallCost(owner[t]) <= B THEN CallCost(owner[t]) ELSE B

CanAdmitFor(owner, t, used, B) ==
  IF Break = NoCostCheck THEN TRUE
  ELSE used + AdmitPointsFor(owner, t, B) <= B

\* The code admits the longest prefix of the line that fits, in line order.
RECURSIVE PrefixFor(_, _, _, _)
PrefixFor(seq, used, B, owner) ==
  IF seq = <<>> THEN {}
  ELSE LET h == Head(seq)
           p == AdmitPointsFor(owner, h, B)
       IN IF CanAdmitFor(owner, h, used, B)
          THEN {h} \union PrefixFor(Tail(seq), used + p, B, owner)
          ELSE {}

Used == SumPoints(LiveHolders)
PassBudget(c) ==
  MinSet({CallBudget(recOwner[t]) : t \in LiveHolders \union LiveLine}
         \union {CallBudget(c)})
PrefixBudget(c) == IF Break = SkipSmallest THEN CallBudget(c) ELSE PassBudget(c)
PassPrefix(c) == PrefixFor(SortLineFor(LiveLine, recOwner), Used, PrefixBudget(c), recOwner)

JoinLine(t) == LiveLine \union {t}
JoinUsed(t) == SumPoints(LiveHolders \ {t})
JoinOwner(t, c) == [u \in Tickets |-> IF u = t THEN c ELSE recOwner[u]]
JoinBudgets(c, t) ==
  {CallBudget(recOwner[u]) : u \in ((LiveHolders \ {t}) \union (LiveLine \ {t}))}
  \union {CallBudget(c)}
JoinBudget(c, t) == MinSet(JoinBudgets(c, t))
JoinPrefixBudget(c, t) == IF Break = SkipSmallest THEN CallBudget(c) ELSE JoinBudget(c, t)
JoinPrefix(c, t) ==
  PrefixFor(SortLineFor(JoinLine(t), JoinOwner(t, c)),
            JoinUsed(t), JoinPrefixBudget(c, t), JoinOwner(t, c))
TakeBack(c) ==
  {u \in Tickets : kind[u] = "kept"
                    /\ keptUntil[u] > now
                    /\ CallReq(recOwner[u]) = CallReq(c)}

Init ==
  /\ kind = [t \in Tickets |-> "none"]
  /\ points = [t \in Tickets |-> 1]
  /\ keptUntil = [t \in Tickets |-> 0]
  /\ recOwner = [t \in Tickets |-> 0]
  /\ stage = [c \in Calls |-> "new"]
  /\ wrapperAlive = [c \in Calls |-> TRUE]
  /\ childAlive = [c \in Calls |-> FALSE]
  /\ spawned = [c \in Calls |-> FALSE]
  /\ ticketOf = [c \in Calls |-> -1]
  /\ now = 0
  /\ temp = {}
  /\ afterPass = FALSE
  /\ budgetFloor = Budget
  /\ ticketOrdered = TRUE
  /\ nestedDone = FALSE

\* Queue::join: under state.lock, read the line, write the waiter record, and
\* run the pass. The waiter's own process keeps the flock on the new file.
Join(c) ==
  \E t \in Tickets :
    LET takeback == TakeBack(c) # {}
        admitted == t \in JoinPrefix(c, t)
        p == AdmitPointsFor(JoinOwner(t, c), t, JoinPrefixBudget(c, t))
    IN
    /\ stage[c] = "new"
    /\ t = IF takeback THEN MinSet(TakeBack(c)) ELSE NextTicket
    /\ kind' = [u \in Tickets |->
                  IF u = t THEN (IF admitted THEN "holder" ELSE "waiting")
                  ELSE IF u \in DropSet THEN "none"
                  ELSE kind[u]]
    /\ recOwner' = [u \in Tickets |->
                      IF u = t THEN c
                      ELSE IF u \in DropSet THEN 0
                      ELSE recOwner[u]]
    /\ points' = [u \in Tickets |->
                    IF u = t /\ admitted THEN p
                    ELSE IF u = t \/ u \in DropSet THEN 1
                    ELSE points[u]]
    /\ keptUntil' = [u \in Tickets |->
                       IF u = t \/ u \in DropSet THEN 0 ELSE keptUntil[u]]
    /\ stage' = [stage EXCEPT ![c] = IF admitted THEN "holder" ELSE "waiting"]
    /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = TRUE]
    /\ ticketOf' = [ticketOf EXCEPT ![c] = t]
    /\ budgetFloor' = IF admitted THEN JoinBudget(c, t) ELSE budgetFloor
    /\ ticketOrdered' = (ticketOrdered /\ (takeback \/ t > MaxOnDisk))
    /\ afterPass' = TRUE
    /\ temp' = {}
    /\ UNCHANGED <<childAlive, spawned, now, nestedDone>>

\* Queue::poll: one pass. Only the caller's own record can become a holder.
Poll(c) ==
  LET t == ticketOf[c]
      lost == ~(kind[t] = "waiting" /\ recOwner[t] = c)
      admitted == ~lost /\ t \in PassPrefix(c)
      p == AdmitPointsFor(recOwner, t, PrefixBudget(c))
  IN
  /\ stage[c] = "waiting"
  /\ kind' = [u \in Tickets |->
                IF u \in DropSet THEN "none"
                ELSE IF admitted /\ u = t THEN "holder"
                ELSE kind[u]]
  /\ recOwner' = [u \in Tickets |->
                    IF u \in DropSet THEN 0 ELSE recOwner[u]]
  /\ points' = [u \in Tickets |->
                  IF admitted /\ u = t THEN p
                  ELSE IF u \in DropSet THEN 1
                  ELSE points[u]]
  /\ keptUntil' = [u \in Tickets |->
                     IF u \in DropSet THEN 0 ELSE keptUntil[u]]
  /\ stage' = [stage EXCEPT ![c] = IF lost THEN "done"
                                  ELSE IF admitted THEN "holder"
                                  ELSE "waiting"]
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = ~lost]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = IF lost THEN -1 ELSE t]
  /\ budgetFloor' = IF admitted THEN PassBudget(c) ELSE budgetFloor
  /\ afterPass' = TRUE
  /\ temp' = {}
  /\ UNCHANGED <<childAlive, spawned, now, ticketOrdered, nestedDone>>

\* Queue::give_up: a last pass, then a kept record unlocked, or admission.
GiveUp(c) ==
  LET t == ticketOf[c]
      lost == ~(kind[t] = "waiting" /\ recOwner[t] = c)
      admitted == ~lost /\ t \in PassPrefix(c)
      p == AdmitPointsFor(recOwner, t, PrefixBudget(c))
      kept == ~lost /\ ~admitted
  IN
  /\ stage[c] = "waiting"
  /\ kind' = [u \in Tickets |->
                IF u \in DropSet THEN "none"
                ELSE IF admitted /\ u = t THEN "holder"
                ELSE IF kept /\ u = t THEN "kept"
                ELSE kind[u]]
  /\ recOwner' = [u \in Tickets |->
                    IF u \in DropSet THEN 0 ELSE recOwner[u]]
  /\ points' = [u \in Tickets |->
                  IF admitted /\ u = t THEN p
                  ELSE IF u \in DropSet THEN 1
                  ELSE points[u]]
  /\ keptUntil' = [u \in Tickets |->
                     IF u \in DropSet THEN 0
                     ELSE IF kept /\ u = t THEN now + KEEP
                     ELSE keptUntil[u]]
  /\ stage' = [stage EXCEPT ![c] = IF lost THEN "done"
                                  ELSE IF admitted THEN "holder"
                                  ELSE "kept"]
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = admitted]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = IF admitted THEN t ELSE -1]
  /\ budgetFloor' = IF admitted THEN PassBudget(c) ELSE budgetFloor
  /\ afterPass' = TRUE
  /\ temp' = {}
  /\ UNCHANGED <<childAlive, spawned, now, ticketOrdered, nestedDone>>

\* The command inherits the holder lock, so the slot lives until it exits.
SpawnChild(c) ==
  /\ stage[c] = "holder"
  /\ wrapperAlive[c]
  /\ ~spawned[c]
  /\ ~childAlive[c]
  /\ spawned' = [spawned EXCEPT ![c] = TRUE]
  /\ childAlive' = [childAlive EXCEPT ![c] = TRUE]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, stage, wrapperAlive,
                  ticketOf, now, temp, budgetFloor, ticketOrdered, nestedDone>>

ChildExits(c) ==
  /\ childAlive[c]
  /\ childAlive' = [childAlive EXCEPT ![c] = FALSE]
  /\ spawned' = [spawned EXCEPT ![c] = IF stage[c] = "done" THEN FALSE ELSE spawned[c]]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, stage, wrapperAlive,
                  ticketOf, now, temp, budgetFloor, ticketOrdered, nestedDone>>

CommandDone(c) ==
  /\ stage[c] = "holder"
  /\ wrapperAlive[c]
  /\ ~childAlive[c]
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = FALSE]
  /\ stage' = [stage EXCEPT ![c] = "done"]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = -1]
  /\ spawned' = [spawned EXCEPT ![c] = FALSE]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, childAlive, now, temp,
                  budgetFloor, ticketOrdered, nestedDone>>

\* kill -9 of any process of the call. Every flock it held is gone.
Crash(c) ==
  /\ wrapperAlive[c]
  /\ stage[c] \in {"new", "waiting", "holder"}
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = FALSE]
  /\ stage' = [stage EXCEPT ![c] = "done"]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = -1]
  /\ temp' = temp \union {c}
  /\ spawned' = [spawned EXCEPT ![c] = IF childAlive[c] THEN spawned[c] ELSE FALSE]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, childAlive, now,
                  budgetFloor, ticketOrdered, nestedDone>>

\* A record file that cannot be parsed. Home::read removes it and warns.
Damage(t) ==
  /\ kind[t] \in {"waiting", "holder", "kept"}
  /\ kind' = [kind EXCEPT ![t] = "damaged"]
  /\ recOwner' = [recOwner EXCEPT ![t] = 0]
  /\ points' = [points EXCEPT ![t] = 1]
  /\ keptUntil' = [keptUntil EXCEPT ![t] = 0]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<stage, wrapperAlive, childAlive, spawned, ticketOf, now, temp,
                  budgetFloor, ticketOrdered, nestedDone>>

\* run.rs: HOGTOP_HELD names a live record, so the call runs at once.
Nested ==
  /\ ~nestedDone
  /\ LiveHolders # {}
  /\ nestedDone' = TRUE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, stage, wrapperAlive,
                  childAlive, spawned, ticketOf, now, temp, afterPass, budgetFloor,
                  ticketOrdered>>

Tick ==
  /\ now < MaxTime
  /\ now' = now + 1
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, stage, wrapperAlive,
                  childAlive, spawned, ticketOf, temp, budgetFloor, ticketOrdered,
                  nestedDone>>

Stutter == UNCHANGED vars

Next ==
  \/ \E c \in Calls : Join(c)
  \/ \E c \in Calls : Poll(c)
  \/ \E c \in Calls : GiveUp(c)
  \/ \E c \in Calls : SpawnChild(c)
  \/ \E c \in Calls : ChildExits(c)
  \/ \E c \in Calls : CommandDone(c)
  \/ \E c \in Calls : Crash(c)
  \/ \E t \in Tickets : Damage(t)
  \/ Nested
  \/ Tick
  \/ Stutter

\* The queue's passes and the command's exit take turns. Crashes and giving
\* up are the environment's, so they get no fairness.
Fairness ==
  \A c \in Calls :
    /\ WF_vars(Join(c))
    /\ (PollFair => WF_vars(Poll(c)))
    /\ WF_vars(CommandDone(c))
    /\ WF_vars(ChildExits(c))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety: the live holders always fit the smallest budget in force when the
\* newest holder was admitted.
BudgetFloorHolds == SumPoints(LiveHolders) <= budgetFloor

\* A cost above every budget takes the whole budget, so it runs alone.
OversizeAlone ==
  \A t \in LiveHolders : CallCost(recOwner[t]) > Budget => LiveHolders = {t}

\* Safety: every new ticket is above every ticket on disk at that join.
TicketOrder == ticketOrdered

\* Safety: after a pass, no dead or damaged record is left, and no expired
\* kept place. A kept place in the future may stay.
Swept ==
  afterPass =>
    /\ temp = {}
    /\ \A t \in Tickets :
         \/ kind[t] = "none"
         \/ (kind[t] = "kept" /\ keptUntil[t] > now)
         \/ (kind[t] \in {"waiting", "holder"} /\ LockLive(t))

\* Liveness: a waiter that stays a waiter is admitted.
Liveness ==
  \A c \in Calls : (<>([](stage[c] = "waiting"))) => (<> (stage[c] = "holder"))

=============================================================================
