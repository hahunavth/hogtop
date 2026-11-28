------------------------------- MODULE queue -------------------------------
\* A model of hogtop's queue: record files, the state.lock pass, admission and
\* --max-wait. See README.md for the mapping to src/queue and src/run.rs.
EXTENDS Integers, FiniteSets, Sequences, TLC

CONSTANTS Calls, Persons, MediumCalls, LargeCalls, SmallCalls, ReqB,
          Budget, SmallBudget, MaxTime, Break, PollFair

NoCostCheck == 1
SkipSmallest == 2
IgnoreHolderBudget == 3
SkipHead == 4
PrefixAdmit == 5
LiveTicket == 6
KeepDead == 7
TicketOnly == 8
GiveUpByTicket == 9

ASSUME Calls # {}
ASSUME SmallBudget >= 1 /\ SmallBudget <= Budget
ASSUME MaxTime >= 0

CallClass(c) == IF c \in Persons THEN "person" ELSE "agent"
CallCost(c) == IF c \in LargeCalls THEN Budget + 1
              ELSE IF c \in MediumCalls THEN Budget
              ELSE 1
CallBudget(c) == IF c \in SmallCalls THEN SmallBudget ELSE Budget
CallReq(c) == IF c \in ReqB THEN 2 ELSE 1

\* N calls hand out tickets 0 to N-1, because each join takes one more than the
\* highest ticket on disk. The first ticket of an empty queue is 0, as
\* Snapshot.next_ticket is.
TicketMax == Cardinality(Calls)
Tickets == 0..(TicketMax - 1)
KEEP == 2

VARIABLES
  kind,       \* record at each ticket: none, waiting, kept, holder, damaged
  points,     \* budget points of a holder record
  keptUntil,  \* end of a kept place
  recOwner,   \* call that wrote the record; 0 when the record is absent
  stage,      \* new, waiting, holder, kept, done
  wrapperAlive,
  childAlive,
  spawned,
  ticketOf,   \* the ticket a call owns, or -1
  now,
  afterPass,  \* the last queue action was a read-decide-write pass
  ticketOrdered

vars == <<kind, points, keptUntil, recOwner, stage, wrapperAlive, childAlive,
          spawned, ticketOf, now, afterPass, ticketOrdered>>

RECURSIVE MaxSet(_), MinSet(_)
MaxSet(S) == CHOOSE x \in S : \A y \in S : x >= y
MinSet(S) == CHOOSE x \in S : \A y \in S : x <= y

Present == {t \in Tickets : kind[t] # "none"}
MaxOnDisk == MaxSet({-1} \union Present)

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

\* Home::read takes the next ticket before the same pass drops dead records.
\* The ticket break takes it from the live records only, so a ticket whose
\* record was removed can be handed out again while an older file still sits
\* above it.
NextTicket == IF Break = LiveTicket
             THEN MaxSet({-1} \union LiveHolders \union LiveLine) + 1
             ELSE MaxOnDisk + 1

\* A pass acts on a place only while the record file at its ticket is the file
\* this process locked: Home::holds_file compares device and inode. Every write
\* makes a new file, and only the call that wrote it keeps the place, so the
\* file is the place's own exactly when that call wrote the record.
Ours(c) ==
  /\ ticketOf[c] # -1
  /\ kind[ticketOf[c]] = "waiting"
  /\ (Break = TicketOnly \/ recOwner[ticketOf[c]] = c)

RECURSIVE SumFrom(_, _)
SumFrom(i, S) == IF i > TicketMax THEN 0
                 ELSE (IF i \in S THEN points[i] ELSE 0) + SumFrom(i + 1, S)
SumPoints(S) == SumFrom(0, S)

\* admission.rs: Drop decisions for dead, damaged and expired records.
DropSet ==
  IF Break = KeepDead
  THEN {}
  ELSE {t \in Tickets :
          \/ kind[t] = "damaged"
          \/ (kind[t] \in {"waiting", "holder"} /\ ~LockLive(t))
          \/ (kind[t] = "kept" /\ keptUntil[t] <= now)}

\* Snapshot::read drops a record it cannot parse, and a pass that finds its own
\* record gone returns before admit. Dead records stay for the next pass.
ReadDrop == {t \in Tickets : kind[t] = "damaged"}

RankOf(c) == IF c \in Persons THEN 0 ELSE 1
RankFor(owner, t) == RankOf(owner[t])
Before(owner, t, u) ==
  \/ RankFor(owner, t) < RankFor(owner, u)
  \/ RankFor(owner, t) = RankFor(owner, u) /\ t <= u

\* Whether live waiter `u` is ahead of the place `t` that call `c` just took:
\* a person's command goes before an agent's, then the ticket breaks the tie.
Ahead(owner, u, c, t) ==
  \/ RankFor(owner, u) < RankOf(c)
  \/ RankFor(owner, u) = RankOf(c) /\ u < t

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

\* The tickets a pass admits: the head of the line when its whole cost fits,
\* and no one else. The breaks admit the fitting prefix, or scan past a head
\* that does not fit.
RECURSIVE PrefixFor(_, _, _, _)
PrefixFor(seq, used, B, owner) ==
  IF seq = <<>> THEN {}
  ELSE LET h == Head(seq)
           p == AdmitPointsFor(owner, h, B)
           fits == CanAdmitFor(owner, h, used, B)
       IN IF Break = PrefixAdmit
          THEN (IF fits THEN {h} \union PrefixFor(Tail(seq), used + p, B, owner) ELSE {})
          ELSE IF fits THEN {h}
          ELSE IF Break = SkipHead THEN PrefixFor(Tail(seq), used, B, owner)
          ELSE {}

Used == SumPoints(LiveHolders)
PassBudget(c) ==
  MinSet({CallBudget(recOwner[t]) :
            t \in (IF Break = IgnoreHolderBudget THEN {} ELSE LiveHolders) \union LiveLine}
         \union {CallBudget(c)})
PrefixBudget(c) == IF Break = SkipSmallest THEN CallBudget(c) ELSE PassBudget(c)
PassPrefix(c) == PrefixFor(SortLineFor(LiveLine, recOwner), Used, PrefixBudget(c), recOwner)

JoinLine(t) == LiveLine \union {t}
JoinUsed(t) == SumPoints(LiveHolders \ {t})
JoinOwner(t, c) == [u \in Tickets |-> IF u = t THEN c ELSE recOwner[u]]
JoinBudgets(c, t) ==
  {CallBudget(recOwner[u]) :
     u \in ((IF Break = IgnoreHolderBudget THEN {} ELSE LiveHolders \ {t}) \union (LiveLine \ {t}))}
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
  /\ afterPass = FALSE
  /\ ticketOrdered = TRUE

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
    /\ ticketOrdered' = (ticketOrdered /\ (takeback \/ t > MaxOnDisk))
    /\ afterPass' = TRUE
    /\ UNCHANGED <<childAlive, spawned, now>>

\* Queue::poll: one pass. Only the caller's own record can become a holder.
Poll(c) ==
  LET t == ticketOf[c]
      lost == ~Ours(c)
      dropped == IF lost THEN ReadDrop ELSE DropSet
      admitted == ~lost /\ t \in PassPrefix(c)
      p == AdmitPointsFor(recOwner, t, PrefixBudget(c))
  IN
  /\ stage[c] = "waiting"
  /\ kind' = [u \in Tickets |->
                IF u \in dropped THEN "none"
                ELSE IF admitted /\ u = t THEN "holder"
                ELSE kind[u]]
  /\ recOwner' = [u \in Tickets |->
                    IF u \in dropped THEN 0 ELSE recOwner[u]]
  /\ points' = [u \in Tickets |->
                  IF admitted /\ u = t THEN p
                  ELSE IF u \in dropped THEN 1
                  ELSE points[u]]
  /\ keptUntil' = [u \in Tickets |->
                     IF u \in dropped THEN 0 ELSE keptUntil[u]]
  /\ stage' = [stage EXCEPT ![c] = IF lost THEN "done"
                                  ELSE IF admitted THEN "holder"
                                  ELSE "waiting"]
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = ~lost]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = IF lost THEN -1 ELSE t]
  /\ afterPass' = ~lost
  /\ UNCHANGED <<childAlive, spawned, now, ticketOrdered>>

\* Queue::give_up: a last pass, then a kept record unlocked, or admission.
GiveUp(c) ==
  LET t == ticketOf[c]
      lost == ~Ours(c)
      admitted == ~lost /\ t \in PassPrefix(c)
      p == AdmitPointsFor(recOwner, t, PrefixBudget(c))
      own == IF Break = GiveUpByTicket THEN t # -1 /\ kind[t] = "waiting" ELSE ~lost
      kept == own /\ ~admitted
      dropped == IF lost THEN ReadDrop ELSE DropSet
  IN
  /\ stage[c] = "waiting"
  /\ kind' = [u \in Tickets |->
                IF u \in dropped THEN "none"
                ELSE IF admitted /\ u = t THEN "holder"
                ELSE IF kept /\ u = t THEN "kept"
                ELSE kind[u]]
  /\ recOwner' = [u \in Tickets |->
                    IF u \in dropped THEN 0 ELSE recOwner[u]]
  /\ points' = [u \in Tickets |->
                  IF admitted /\ u = t THEN p
                  ELSE IF u \in dropped THEN 1
                  ELSE points[u]]
  /\ keptUntil' = [u \in Tickets |->
                     IF u \in dropped THEN 0
                     ELSE IF kept /\ u = t THEN now + KEEP
                     ELSE keptUntil[u]]
  /\ stage' = [stage EXCEPT ![c] = IF lost THEN "done"
                                  ELSE IF admitted THEN "holder"
                                  ELSE "kept"]
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = admitted]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = IF admitted THEN t ELSE -1]
  /\ afterPass' = ~lost
  /\ UNCHANGED <<childAlive, spawned, now, ticketOrdered>>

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
                  ticketOf, now, ticketOrdered>>

ChildExits(c) ==
  /\ childAlive[c]
  /\ childAlive' = [childAlive EXCEPT ![c] = FALSE]
  /\ spawned' = [spawned EXCEPT ![c] = IF stage[c] = "done" THEN FALSE ELSE spawned[c]]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, stage, wrapperAlive,
                  ticketOf, now, ticketOrdered>>

CommandDone(c) ==
  /\ stage[c] = "holder"
  /\ wrapperAlive[c]
  /\ ~childAlive[c]
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = FALSE]
  /\ stage' = [stage EXCEPT ![c] = "done"]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = -1]
  /\ spawned' = [spawned EXCEPT ![c] = FALSE]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, childAlive, now, ticketOrdered>>

\* kill -9 of any process of the call. Every flock it held is gone.
Crash(c) ==
  /\ wrapperAlive[c]
  /\ stage[c] \in {"new", "waiting", "holder"}
  /\ wrapperAlive' = [wrapperAlive EXCEPT ![c] = FALSE]
  /\ stage' = [stage EXCEPT ![c] = "done"]
  /\ ticketOf' = [ticketOf EXCEPT ![c] = -1]
  /\ spawned' = [spawned EXCEPT ![c] = IF childAlive[c] THEN spawned[c] ELSE FALSE]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, childAlive, now, ticketOrdered>>

\* A record file that cannot be parsed. Home::read removes it and warns.
Damage(t) ==
  /\ kind[t] \in {"waiting", "holder", "kept"}
  /\ kind' = [kind EXCEPT ![t] = "damaged"]
  /\ recOwner' = [recOwner EXCEPT ![t] = 0]
  /\ points' = [points EXCEPT ![t] = 1]
  /\ keptUntil' = [keptUntil EXCEPT ![t] = 0]
  /\ afterPass' = FALSE
  /\ UNCHANGED <<stage, wrapperAlive, childAlive, spawned, ticketOf, now,
                  ticketOrdered>>

Tick ==
  /\ now < MaxTime
  /\ now' = now + 1
  /\ afterPass' = FALSE
  /\ UNCHANGED <<kind, points, keptUntil, recOwner, stage, wrapperAlive,
                  childAlive, spawned, ticketOf, ticketOrdered>>

Next ==
  \/ \E c \in Calls : Join(c)
  \/ \E c \in Calls : Poll(c)
  \/ \E c \in Calls : GiveUp(c)
  \/ \E c \in Calls : SpawnChild(c)
  \/ \E c \in Calls : ChildExits(c)
  \/ \E c \in Calls : CommandDone(c)
  \/ \E c \in Calls : Crash(c)
  \/ \E t \in Tickets : Damage(t)
  \/ Tick

\* The queue's passes and the command's exit take turns. Crashes and giving
\* up are the environment's, so they get no fairness.
Fairness ==
  \A c \in Calls :
    /\ WF_vars(Join(c))
    /\ (PollFair => WF_vars(Poll(c)))
    /\ WF_vars(CommandDone(c))
    /\ WF_vars(ChildExits(c))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety: the live points fit the budget of every live holder, so a caller
\* with a smaller budget never finds the budget already overrun.
EveryHolderBudget ==
  \A t \in LiveHolders : SumPoints(LiveHolders) <= CallBudget(recOwner[t])

\* Safety: a holder whose cost is above every budget is the only holder.
OversizeAlone ==
  \A t \in LiveHolders : CallCost(recOwner[t]) > Budget => LiveHolders = {t}

\* Safety: every new ticket is above every ticket on disk at that join.
TicketOrder == ticketOrdered

\* Safety: after a pass, no dead or damaged record is left, and no kept place
\* has expired. A kept place in the future may stay.
Swept ==
  afterPass =>
    \A t \in Tickets :
      \/ kind[t] = "none"
      \/ (kind[t] = "kept" /\ keptUntil[t] > now)
      \/ (kind[t] \in {"waiting", "holder"} /\ LockLive(t))

\* Safety: a call that becomes a holder had no live waiter ahead of it in line
\* order.
HeadFirst ==
  [][\A c \in Calls :
      (stage[c] # "holder" /\ stage'[c] = "holder") =>
        ~\E u \in LiveLine : Ahead(recOwner, u, c, ticketOf'[c])]_vars

\* Safety: a call that becomes a holder had no live waiter of its class with a
\* lower ticket, so agents keep first-come order among themselves.
FirstCome ==
  [][\A c \in Calls :
      (stage[c] # "holder" /\ stage'[c] = "holder") =>
        ~\E u \in LiveLine :
          RankFor(recOwner, u) = RankOf(c) /\ u < ticketOf'[c]]_vars

\* Safety: a call becomes a holder only under a record it wrote itself.
OwnAdmission ==
  [][\A c \in Calls :
      (stage[c] # "holder" /\ stage'[c] = "holder") =>
        recOwner'[ticketOf'[c]] = c]_vars

\* Safety: a live call keeps its record. The record at its ticket changes only
\* when it is damaged, or when that call's own pass rewrites it.
OwnRecord ==
  [][\A c \in Calls :
      \A t \in Tickets :
        (  /\ kind[t] \in {"waiting", "holder"}
           /\ recOwner[t] = c
           /\ LockLive(t)
           /\ (kind'[t] # kind[t] \/ recOwner'[t] # c)
        ) =>
        \/ kind'[t] = "damaged"
        \/ (recOwner'[t] = c
            /\ (stage'[c] # stage[c] \/ ticketOf'[c] # ticketOf[c]))]_vars

\* Liveness: a waiter that stays a waiter is admitted.
Liveness ==
  \A c \in Calls : (<>([](stage[c] = "waiting"))) => (<> (stage[c] = "holder"))

=============================================================================
