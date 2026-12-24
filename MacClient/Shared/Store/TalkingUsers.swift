import Observation

/// Who is talking right now. It's kept apart from the list of users because it changes
/// several times a second: a row that shows one person is redrawn, not a tree of thousands.
@MainActor @Observable public final class TalkingUsers {
    @MainActor @Observable public final class Person {
        /// How they talk; nil while they are silent.
        public fileprivate(set) var state: TalkingState?
        public var isTalking: Bool { state != nil }
    }

    /// Session ids of everyone who talks. Read this only to show several people at once.
    public private(set) var sessions: Set<UInt32> = []
    @ObservationIgnored private var people: [UInt32: Person] = [:]

    /// The same object for as long as the person is on the server.
    public func person(_ session: UInt32) -> Person {
        if let known = people[session] { return known }
        let new = Person()
        people[session] = new
        return new
    }

    /// Whether anything changed.
    @discardableResult
    func set(_ session: UInt32, _ state: TalkingState?) -> Bool {
        let person = person(session)
        guard person.state != state else { return false }
        person.state = state
        if state == nil { sessions.remove(session) } else { sessions.insert(session) }
        return true
    }

    /// Takes over what a new list of users says and forgets who left.
    func update(from users: [UserInfo]) {
        let present = Set(users.map(\.sessionId))
        for session in people.keys where !present.contains(session) {
            set(session, nil)
            people[session] = nil
        }
        for user in users where user.isTalking || people[user.sessionId] != nil {
            set(user.sessionId, user.isTalking ? user.talkingState : nil)
        }
    }
}
