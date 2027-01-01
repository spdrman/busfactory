# RY-18: weekly survey and the day 90 survey

A plain text form. Each person copies it, fills it in and sends the file to the keeper, who types the answers into [measurement-sheet.csv](measurement-sheet.csv). Three minutes. Please keep names of clients and secrets out of it.

## Weekly (every Monday, about the week before)

```
person: pNN        week: W
Q1  Waiting for my checks this week was acceptable.   1 2 3 4 5   (1 = not at all, 5 = completely)
Q2  My machine stayed usable while checks ran.        1 2 3 4 5
Q3  Times I bypassed Rigyard to run a command directly: 0   1-2   3-9   10+
    Main reason (one): too slow to start / refused when it should not / did not trust the result /
                       quick one-off / forgot / other
Q4  Anything surprising, broken, or missing? One or two lines, no names, no client data.
Q5  If it went away next week I would miss it.        1 2 3 4 5
```

Q1 feeds M11, Q2 feeds M20, Q3 feeds M12, Q4 feeds M19, Q5 is read next to M06. No question is required, and a blank is a blank, not a zero.

## Day 90 (once)

```
E1  I would keep using it without anybody asking me to.            1 2 3 4 5
E2  Getting started was ...  easy / fine / hard / I needed help
E3  The one thing I would change first:
E4  Which of these would help you most? (pick one)
      a wait estimate that learns from past runs
      identical checks sharing one run
      a view and shared limits for my whole team
      old waiting jobs cancelled when I push again
      none of these
E5  Was there ever a day you did not trust a result? What happened?
```

E4 feeds M19 only when it agrees with what the journal shows. A wish alone justifies nothing: the candidate's own measure has to clear its threshold in [candidates.csv](candidates.csv).
